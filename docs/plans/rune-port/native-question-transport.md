# Native question transport

2026-11-06. Bounded Rust transport component based on accepted platform checkpoint `45534bc4fcf4afcc75a9b1e034b251ac5bbe2eab`. The response controller, UI, capability negotiation, daemon population, and installed build remain separate work. This component does not assign host authority based on local colocation.

## Existing contracts

The implementation follows `main/services/aiden-remote-protocol.ts` pending-question/request/receipt parsers, `renderer/shared/ask-user-question.ts`, `main/services/aiden-remote-host-runs.ts`, and the existing Swift/Kotlin question consumers. It preserves the current v1 fields and routes.

| Rust API/type | Existing wire shape or caller obligation |
| --- | --- |
| `Question`, `QuestionOption`, `QuestionAnswer`, `QuestionResponse` | Questions retain their raw option labels. Responses contain only `cancelled` and `answers`; answers use existing `questionIndex`, `kind`, and `answer` or `selected`. |
| `parse_stream_question(value, stream, chat)` | Parses the exact `{ question: value-or-null }` envelope. A non-null `StreamQuestion` requires prompt, stream, chat and tool-call IDs, questions, and expiry. Stream and chat must match the supplied expectations. |
| `Client::stream_question(stream, chat)` | Reads `GET /streams/{stream}/question` once, then runs that parser. Null means absent or settled. |
| `parse_run_question(value, expected_run_id)` | Parses a run SSE `question_required` payload or question entry from its snapshot. `RunQuestion` requires prompt ID, tool-call ID and questions; expiry is optional and explicit null is invalid. |
| `RunQuestionSnapshot` | Local wrapper associating the parsed question with the caller's validated run event ID. It is not serializable as a wire DTO. The prompt has no run/chat ID and cannot establish its own run identity. There is no run-question GET route. |
| `parse_question_response(value, questions)` | Validates and normalizes answers against the bound prompt. The controller can retain this normalized immutable intent before dispatch. |
| `Client::respond_question(stream, chat, prompt_id, pending, response, key)` | Revalidates the complete supplied stream prompt, target IDs, and answer semantics before `POST /questions/{prompt_id}/respond`. |
| `Client::respond_run_question(run, prompt_id, pending, response, key)` | Checks the supplied local run binding and prompt ID, revalidates the run prompt and answers, then posts to `/runs/{run}/questions/{prompt_id}/respond`. |
| `QuestionReceipt`, `RunQuestionReceipt` | Validate exact fields, prompt ID and strict resolution timestamp. Run receipts also require the expected run ID and the host's existing `answered` or `expired` outcome. A cancellation response may receive `answered`; it does not invent a new receipt outcome. |

Callers must obtain prompts from the active authoritative host/event, bind activation/navigation/attempt ownership, and retain the same stable key and immutable normalized intent across an uncertain outcome. These APIs check the supplied bindings; they cannot prove that the caller's captured prompt is still current. The host decides settlement, expiry, authorization and idempotency. Local clocks do not fabricate expiry or block replay of an expired prompt's original response key. A receipt failure after a write remains a possible uncertain outcome for controller policy.

All requests use the existing authenticated HTTPS client, certificate-chain and hostname verification, exact SPKI pin, disabled proxy use and refused redirects. The shared HTTP builder explicitly disables reqwest's default protocol-NACK retry policy. Reads and writes make one attempt; existing approval API signatures and request bodies remain unchanged. The locked reqwest is 0.12.28 and the compiled feature set omits HTTP/2. This is an explicit retry-policy constraint, not evidence that an HTTP/2 protocol-NACK retry bug was reproduced in this build.

## Grammar and bounds

Question and option fields reject unknown keys and wrong or missing types, including a missing Boolean `multiSelect`. The strict native DTOs require fields that the shared agent-input normalizer can default. The supported published prompt shape already includes those fields.

A questionnaire contains 1 to 4 unique questions and each question has 2 to 5 options. Question text is limited to 1,000 Unicode code points, headers to 16, labels to 60, descriptions to 2,000, and custom answers to 4,000. Question text, headers, labels, descriptions, custom answers, and single-option answers normalize ECMAScript edge whitespace. Multi-select labels retain exact raw identity. Astral Unicode characters count once; BOM follows ECMAScript whitespace semantics and NEL does not.

The case-insensitive `(Recommended)` suffix is display-only. Raw normalized labels, including that suffix, remain option-answer identities. Duplicate displayed labels, duplicate normalized question text, and the exact reserved display labels `Other`, `Type something.`, and `Next` are rejected.

Single-option answers require a single-choice question and a raw matching label. Multi answers require a multi-select question, 1 to 5 unique exact matching labels, and no foreign entries. Custom text is supported for either mode. Answer indices must be unique integers within the bound prompt; an omitted index is skipped. Empty answer lists are valid. Cancellation remains distinct from an all-skipped non-cancelled response; even cancelled responses must validate any supplied answers against the prompt.

Route and binding IDs use the transport's existing 1 to 128 ASCII identifier grammar, rejecting unsafe path characters and `.`/`..`. Dates are bounded to 64 bytes and require uppercase `T`/`Z` or an explicit RFC 3339 offset, a real calendar date, seconds below 60, and valid clock/offset fields. The parser does not infer a remaining duration from a local clock. Received JSON retains the existing transport's 16 MiB response-byte bound; the typed question and answer limits apply before exposure or writing.

## Focused verification

The ten `remote::question_tests` cases use independent literal expected fixtures and the existing real Rust HTTPS fixture. They cover raw recommended identity, single/multiple/custom answers, skips/cancellation, all text limits with astral Unicode, ECMAScript whitespace, question/option cardinality, duplicate/reserved labels, strict fields, stream/run shape differences, required/optional expiry, unsafe identities, impossible dates, foreign indices, wrong answer modes, and receipt identity/date mismatches.

A negative transport case passes malformed prompts, foreign answers, wrong prompt/stream/chat/run identities and an unsafe key through the real client methods. The listener observes no TCP connection. The TLS case verifies the exact stream snapshot/response and run response routes, literal wire bodies, caller-owned keys, receipt rejection, and a lost acknowledgement after the server consumed one write. A completion channel lets the server inspect its listener after the client finishes; no queued retry connection is present. The fixture does not inject protocol NACKs. It uses the production verifier with a fixture private CA and exact SPKI pin; no verification bypass or insecure HTTP client is introduced.

```sh
cargo test --manifest-path packages/rune-macos/Cargo.toml --locked -j1 question_tests
```

The first compile caught and corrected local Rust slice-versus-array comparisons before tests executed. The corrected component passed all 10 tests with Cargo jobs limited to one and default test threading, with 76 unrelated tests filtered out. The fixtures use separate temporary listeners and no process-global environment mutation. Full-suite, native UI/controller lifecycle, live provider, packaged app, mobile runtime and installed-build acceptance are not claimed. No wire contract or existing Swift/Kotlin implementation changed.

Documentation claims were checked in the root README, PRODUCT, Remote API guide, plan index, CLI README, Rune README and mobile READMEs. The existing unsupported native question/UI and daemon statements remain accurate until their owning integration lands; this component changes no plan status or shipped capability.
