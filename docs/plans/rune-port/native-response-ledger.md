# Native response ledger

2026-11-06. Bounded platform component for future native question and approval controllers. There are no production callers yet. This component makes no native response, device, hosted CI or parity acceptance claim.

## API and ownership

`packages/rune-macos/src/idempotency.rs` adds the crate-private helpers:

```rust
retain_response_in(
    connection: &Connection,
    target: &ResponseTarget<'_>,
    immutable_intent: &serde_json::Value,
    pending_directory: Option<&Path>,
) -> Result<String, RemoteError>

complete_response_in(
    connection: &Connection,
    target: &ResponseTarget<'_>,
    immutable_intent: &serde_json::Value,
    original_key: &str,
    pending_directory: Option<&Path>,
) -> Result<(), RemoteError>
```

`ResponseTarget` has a `chat_id`, a typed `ResponseTargetId::Stream(id)` or `Run(id)`, and a typed `ResponseInteraction::Question(id)` or `Approval(id)`. Target IDs, host instance and device IDs use the existing Remote identifier rule, 1 through 128 ASCII letters, digits or `_ - . :`, excluding `.` and `..`. The pin must be nonempty, at most 256 bytes and printable ASCII. These are storage admission bounds, not host identity authentication.

The controller must supply the original captured `Connection` and host-validated target. The helpers neither grant authority nor validate host payloads, capabilities, offered scopes, answer membership, expiry or acknowledgement semantics. The controller must still enforce those contracts and retain the admitted immutable request body in memory for an explicit retry. No prompts, answers or request bodies are recovered from this ledger.

The durable guard hashes the host instance, exact SPKI pin, chat, typed Stream/Run identity and typed question/approval identity. The immutable response intent is canonical JSON hashed separately. The entire admitted body must be included in that intent. For approvals this includes decision, scope and structured options. For questions this includes cancellation and the exact validated answer payload. Object key order is immaterial; array order and values remain significant.

A UI binding identifies activation epoch, navigation and replacement generation. It is ephemeral. Do not include those fields in the durable target or intent. Navigation, host switching and relaunch do not authorize deleting or replacing an unresolved receipt. A reused prompt identity remains gated by its original attempt until the controller can safely complete it from authoritative evidence.

## Retention and completion

Retention returns the same UUID for the same original device, durable guard and immutable intent after reopening storage or relaunching. A changed decision, scope, answer or cancellation cannot reuse the original key or allocate another key under that unresolved guard. A different device cannot retain or complete it. Host instance, pin, target kind, chat and interaction identity each distinguish guards.

Completion requires the exact original connection authority, target, intent digest and key. A missing receipt or a stale completion returns an error. In particular, acknowledgement A cannot remove replacement B even if both concern the same prompt. Only the controller can decide when a definite acknowledgement permits completion. Unknown outcomes, HTTP errors, SSE settlement, discarded UI bindings and generic cleanup do not themselves invoke completion. The helper never sends or automatically retries anything.

Records live in `pending/responses/response-v1-<guard digest>.json`. The injected directory is the parent `pending` directory, matching existing chat helper conventions. With no override, it is `~/Library/Application Support/Aiden Rune/pending`. Existing chat receipts and their legacy JSON scanner remain unchanged and do not traverse `responses`.

Each response receipt contains only `version`, random `key`, `created`, original `deviceId` and `intentDigest`. The filename contains a digest, not the original target. No host endpoint, pin, target IDs, question text, answer text, prompt or credential is persisted. Digests do not encrypt low-entropy intents; the ledger stays private local storage.

## Storage bounds and failure policy

The response directory uses the existing permanent descriptor lock and explicit unlock on drop, including its inherited-fork behavior. Admission fails immediately on contention; completion uses the existing bounded wait. Records use exclusive creation, mode `0600`, no symlink following, file and directory synchronization before returning an admitted key. The pending and response directories use the existing private-directory checks and mode `0700`. The caller supplies a trusted storage hierarchy; this is not containment against a hostile local process concurrently replacing ancestor directories.

Before any receipt is created or removed, the bounded scan validates every response record. It refuses unknown entries, symlinks, nonfiles, hard links, unexpected owner or public permissions, invalid schema, invalid UUID/digest/device, records larger than 1024 bytes and damaged JSON. The permanent lock file is checked by the existing lock implementation. The limit is 100 unresolved records. At that limit an existing matching attempt can be recovered or completed, but a new guard is refused.

Records older than 23 hours or more than 60 seconds in the future block admission and completion. Expiry does not rotate keys or delete receipts. Recovery then requires a controller-owned authoritative review policy; this component adds no purge action. An intent is limited to 128 KiB of serialized canonical JSON, 4096 nodes and 32 levels. Invalid IDs and oversized intents fail before creating storage.

A storage write or synchronization failure returns an error and admits no send. A partial record can remain to fail closed on the next scan. The controller must not dispatch on any error. A completion persistence error must also remain visible to the controller. These helpers do not classify an unknown host outcome as a definite rejection.

## Validation

Behavioral temporary-directory fixtures cover reopen recovery, changed decision/scope/answers/cancellation, foreign device refusal, host/pin/target separation, stale completion, corrupt and expired storage, content-free records, legacy scan isolation, invalid IDs, oversized intent, record count, symlinks/hard links, lock contention and actual receipt-write failure under a child-local file-size limit.

The focused run passed all 12 response tests, with zero failures and 60 other tests filtered out. Command: `CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path packages/rune-macos/Cargo.toml idempotency::tests::response_ -- --test-threads=1`. Root reduced the original two-job budget to one because other lane checks were active. Incremental compilation took 9.73 seconds and tests took 2.37 seconds. Global load averages were 39.78/115.18/77.61 at start and 35.79/110.60/76.64 at completion. Existing unrelated dead-code warnings remained. No full Rust suite was run. Controller held-ack schedules, response/SSE ordering, native UI validation, production transport wiring and original-authority acknowledgement policy remain root-owned work. No protocol, server, mobile, controller, UI, manifest or existing chat receipt schema changes are included.
