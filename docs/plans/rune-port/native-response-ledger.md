# Native response ledger

2026-11-06. Bounded storage component for native question and approval controllers. Controller wiring and authority policy are root-owned and reviewed separately. These storage helpers make no native response, device, hosted CI or parity acceptance claim.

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

unresolved_response_in(
    connection: &Connection,
    target: &ResponseTarget<'_>,
    pending_directory: Option<&Path>,
) -> Result<Option<ResponseRecovery>, RemoteError>

struct ResponseRecovery {
    original_device_matches: bool,
}
```

`ResponseTarget` has a `chat_id`, a typed `ResponseTargetId::Stream(id)` or `Run(id)`, and a typed `ResponseInteraction::Question(id)` or `Approval(id)`. Target IDs, host instance and device IDs use the existing Remote identifier rule, 1 through 128 ASCII letters, digits or `_ - . :`, excluding `.` and `..`. The pin must be nonempty, at most 256 bytes and printable ASCII. These are storage admission bounds, not host identity authentication.

The controller must supply the original captured `Connection` and host-validated target. The helpers neither grant authority nor validate host payloads, capabilities, offered scopes, answer membership, expiry or acknowledgement semantics. The controller must still enforce those contracts and retain the admitted immutable request body in memory for an explicit retry. No prompts, answers or request bodies are recovered from this ledger.

The durable guard hashes the host instance, exact SPKI pin, chat, typed Stream/Run identity and typed question/approval identity. The immutable response intent is canonical JSON hashed separately. The entire admitted body must be included in that intent. For approvals this includes decision, scope and structured options. For questions this includes cancellation and the exact validated answer payload. Object key order is immaterial; array order and values remain significant.

A UI binding identifies activation epoch, navigation and replacement generation. It is ephemeral. Do not include those fields in the durable target or intent. Navigation, host switching and relaunch do not authorize deleting or replacing an unresolved receipt. A reused prompt identity remains gated by its original attempt until the controller can safely complete it from authoritative evidence.

## Retention and completion

Within the retry age window, retention returns the same UUID for the same original device, durable guard and immutable intent after reopening storage or relaunching. A changed decision, scope, answer or cancellation cannot reuse the original key or allocate another key under that unresolved guard. A different device cannot retain or complete it. Host instance, pin, target kind, chat and interaction identity each distinguish guards.

Completion requires the exact original connection authority, target, intent digest and key. A missing receipt or a stale completion returns an error. In particular, acknowledgement A cannot remove replacement B even if both concern the same prompt. Only the controller can decide when a definite acknowledgement permits completion. Unknown outcomes, HTTP errors, SSE settlement, discarded UI bindings and generic cleanup do not themselves invoke completion. The helper never sends or automatically retries anything.

Records live in `pending/responses/response-v1-<guard digest>.json`. The injected directory is an explicit preexisting trusted durable `pending` anchor. The caller must create and synchronize that anchor before passing it; a missing anchor fails closed. With no override, the preexisting, owned, nonsymlink HOME directory is the trusted durable anchor and storage is `~/Library/Application Support/Aiden Rune/pending`. The helper creates the missing fixed child chain itself. The anchor must be absolute; a relative or traversing anchor fails closed. Existing chat receipts and their legacy JSON scanner remain unchanged and do not traverse `responses`.

Each response receipt contains only `version`, random `key`, `created`, original `deviceId` and `intentDigest`. The filename contains a digest, not the original target. No host endpoint, pin, target IDs, question text, answer text, prompt or credential is persisted. Digests do not encrypt low-entropy intents; the ledger stays private local storage.

## Read-only unresolved lookup

`unresolved_response_in` hydrates unresolved presence without needing the original answer or decision body. It uses the same host instance, exact SPKI and typed target guard as retention. `Some(ResponseRecovery)` contains only `original_device_matches`; no key, intent digest, body, prompt, credential or target identity is returned. Presence grants no authority and does not admit a retry. A different device sees presence with `false`, rather than absence. Aged or future-dated receipts remain unresolved, and a valid unrelated aged receipt does not block the matching-target lookup.

The lookup never creates a directory, lock or receipt, changes permissions, synchronizes an admission, completes a record, allocates a key or purges storage. It requires the same preexisting trusted anchor as retention. A missing injected anchor is an error. Missing descendants below an existing trusted anchor return `None`. Existing private response storage is inspected under a shared nonblocking lock opened without creation; existing mutation helpers use their exclusive lock. The same fork-safe lock guard releases the query lock on return. An empty response directory without a lock returns `None`, while any existing entry without its original lock fails closed.

All existing entries still undergo the bounded structure, owner, mode, symlink, hard-link, size and record-count checks. The read refuses unsafe app-owned directory permissions rather than repairing them. Lock contention, unreadable storage, missing locks with records, partial JSON and any other invalid existing state return an error. Callers must preserve Unknown on error, not interpret an unsuccessful read as absence. Only a successful matching-target `None` proves no local unresolved receipt in that snapshot. Refresh and relaunch handling belongs to the controller and must not turn presence into Ready merely because it has discarded its in-memory attempt.

## Storage bounds and failure policy

The response directory uses the existing permanent descriptor lock and explicit unlock on drop, including its inherited-fork behavior. Admission fails immediately on contention; completion uses the existing bounded wait. Records use exclusive creation, mode `0600` and no symlink following. Both first admission and reuse of a saved key synchronize the exact validated receipt descriptor, then every directory from `responses` through the trusted anchor. For the default path this includes `pending`, `Aiden Rune`, `Application Support`, `Library` and HOME. Every synchronization error blocks admission while preserving the original receipt and key. Readable JSON and an already existing directory chain do not prove a previous synchronization succeeded. A retry must successfully perform all boundaries again.

Directory setup validates type, owner and symlinks before use. It creates missing children one at a time with mode `0700`, and enforces private mode on the Aiden app namespace, `pending` and `responses`. It preserves the permissions of existing HOME, Library and Application Support directories. The injected anchor is the app-owned pending directory, so private mode also applies there. The caller supplies a trusted durable anchor and ancestor hierarchy; this is not containment against a hostile local process concurrently replacing ancestor directories.

Before any receipt is created or removed, the bounded scan validates every response record. It refuses unknown entries, symlinks, nonfiles, hard links, unexpected owner or public permissions, invalid schema, invalid UUID/digest/device, records larger than 1024 bytes and damaged JSON. The permanent lock file is checked by the existing lock implementation. The limit is 100 unresolved records. At that limit an age-eligible matching attempt can be recovered and an exact acknowledged attempt can be completed, but a new guard is refused. Valid aged receipts remain stored and count toward that limit.

A matching receipt older than 23 hours or more than 60 seconds in the future blocks retry admission for that target. It cannot authorize a fresh key or changed intent. A valid aged receipt for a different target does not block independent admission. Exact definite acknowledgement completion can retire an aged or future-dated receipt, because it admits no network mutation and still requires the original authority, immutable intent and key. Structure, ownership, security and count checks still apply to all records and to completion. Expiry itself never rotates keys or deletes receipts. This component adds no automatic cleanup or resend. An intent is limited to 128 KiB of serialized canonical JSON, 4096 nodes and 32 levels. Invalid IDs and oversized intents fail before creating storage.

A storage write or synchronization failure returns an error and admits no send. A partial record can remain to fail closed on the next scan. The controller must not dispatch on any error. A completion persistence error must also remain visible to the controller. These helpers do not classify an unknown host outcome as a definite rejection.

## Validation

Behavioral temporary-directory fixtures cover reopen recovery, changed decision/scope/answers/cancellation, foreign device refusal, host/pin/target separation, stale completion, corrupt and expired storage, content-free records, legacy scan isolation, invalid IDs, oversized intent, record count, symlinks/hard links, lock contention and actual receipt-write failure under a child-local file-size limit.

The initial component run passed all 12 response tests, with zero failures and 60 other tests filtered out. Command: `CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path packages/rune-macos/Cargo.toml idempotency::tests::response_ -- --test-threads=1`. Root reduced the original two-job budget to one because other lane checks were active. Incremental compilation took 9.73 seconds and tests took 2.37 seconds. Global load averages were 39.78/115.18/77.61 at start and 35.79/110.60/76.64 at completion. Existing unrelated dead-code warnings remained. No full Rust suite was run. Independent review then found two durability gaps that those initial fixtures did not cover: newly created ancestor entries were not all synchronized, and readable saved JSON could bypass a failed earlier synchronization.

The correction adds an explicit trusted anchor policy and four behavioral fixtures. Internal admission-boundary fault injection fails actual production synchronization steps without changing the production default, which calls `File::sync_all`. Fixtures assert that file-sync and every directory-sync failure return no admitted key, readable retries still fail while the fault remains, the stored key survives unchanged, and admission succeeds under that same key only after all boundaries succeed. They cover a fresh default-shaped directory tree, missing injected anchor refusal and preservation of generic directory permissions. Existing fixtures now explicitly create and synchronize their injected anchor.

The corrected focused run passed 16/16 tests, zero failures and 70 filtered, with default test threading. Command: `CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path packages/rune-macos/Cargo.toml idempotency::tests::response_`. Compilation took 6.72 seconds and tests took 1.39 seconds. Starting global load averages were 22.56/51.18/58.92. No full suite or physical power-loss test was run. Controller held-ack schedules, response/SSE ordering, native UI validation, production transport wiring and original-authority acknowledgement policy remain root-owned work. No protocol, server, mobile, controller, UI, manifest or existing chat receipt schema changes are included.


A later root review found that the earlier global age check blocked independent prompts and exact late acknowledgement cleanup. The new behavioral fixture reproduced RED before the production correction: rewriting only A's creation time caused new independent prompt B to fail with the old age error. The fix applies age only to the matched receipt in retention. The fixture covers expired and future-dated A, unchanged failed retry and changed-intent refusal, independent B admission, wrong authority/key/intent and corrupt record refusal, then exact late A completion preserving B. The capacity fixture also proves that a valid aged receipt still counts toward 100.

The latest focused run passed 17/17 with zero failures, 70 filtered and default threading. The command remains `CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path packages/rune-macos/Cargo.toml idempotency::tests::response_`. Compilation took 3.70 seconds and tests took 1.77 seconds. The preceding exact RED case failed 0/1 at B admission, with compilation 3.67 seconds and execution 0.02 seconds. Logs are `/tmp/rune-response-age-red.log` and `/tmp/rune-response-age-green.log` for local investigation. Earlier 12/16 results remain historical; no full suite, controller response or parity acceptance is claimed.


The read-only lookup adds eight `response_query_` fixtures. They compare recursive file contents, entries, modes and modification times before and after each lookup. Coverage includes no storage creation on first read, absent injected anchor refusal, original and foreign devices, fresh caller reconstruction, expired/future receipt presence, unrelated target/host/pin absence, corrupt records, missing locks, lock contention, unsafe permissions, symlinked directories/locks and the 100-record bound. The coordinated run passed 25/25, zero failures and 100 filtered, covering the existing 17 admission tests and eight lookup fixtures with default test threading. Command: `CARGO_BUILD_JOBS=1 cargo test --locked --manifest-path packages/rune-macos/Cargo.toml idempotency::tests::response_`. Compilation took 6.37 seconds and tests took 1.99 seconds. The local log is `/tmp/rune-response-readonly-green.log`. Existing unrelated dead-code warnings remain; no full suite was run. Controller Unknown hydration tests and exact-head review are separate root-owned gates.
