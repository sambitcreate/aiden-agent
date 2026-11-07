# Read-only question recap review

November 6, 2026. A fresh independent GPT-6.1 Sol/high reviewer inspected source candidate `7e8dfdaf133947bb5ae8c309f5db49b963a4d0c3` against accepted baseline `8c5f4ca90f9160888693d16246689507ff7e4647`. No actionable findings. Review covered the typed snapshot boundary, validation, anchors/order, string preservation, read-only rendering, behavioral tests, capture tools, docs and frozen-f7 desktop/Swift/Kotlin semantics.

## Evidence checked

- Native run `108aebe28a9743a6906b3effb7453ba7` contains 16 Answered/Dismissed/Expired/Long captures across both themes and required sizes. The reviewer checked all 64 fixture artifact hashes, the published receipt, source hashes and current binary. The receipt additionally hashes the manifest.
- Cards fit the 80% groups exactly: 512px at the default size and approximately 390.41px at the minimum size. Composer actions remain on screen. The long minimum-width recap starts above the viewport because the transcript is scrolled to its end; the complete text remains in the scrollable transcript.
- Sampled native screenshots show the Option/Multi/Custom/Skipped and terminal labels as readable trailing cards. Frozen-f7 reference captures retain its individually sized cards and different surrounding synthetic conversation. These comparisons establish bounded state evidence, not a whole-screen score.
- Seven owning frozen-f7 source hashes in the reference provenance independently match the Git objects. The reference run passed both theme journeys in 1.5m without retries, including real host-owned 30-second expiry, and produced 12 captures. No recap was injected into reference UI state.
- The retained final narrow log records 10/10 pure Runtime/model tests passing in 0.23s. The reviewer ran no additional builds or tests. The initial 7/10 failure log remains separate; it exposed one real width issue and two test-oracle mistakes, all described in the slice record.

## Accepted boundary and remaining work

The full-snapshot setter rejects malformed input and duplicate IDs atomically. Snapshot order is preserved after matching message anchors; orphan anchors are not appended elsewhere. Provided recap strings are not reconstructed from local submission labels. Submitted answers cannot generate a settled recap, and a recap cannot settle an Unknown pending display or clear its existing intent. The UI has no response actions or receipt/key ownership.

Root still owns completed-tool provenance, wire version, authority/chat scope, replay mapping, stable unique message IDs, navigation cleanup and exact placement within streamed prose. Only fixtures populate this state. No controller/transport/backend/schema/manifest or installed-app change is included. No live mapping, mobile acceptance, VoiceOver, physical IME/CJK segmentation, performance or parity-score approval is implied.

Raw Cargo logs retain their trailing blank lines, which produce evidence-only EOF warnings in whole-diff whitespace checks. Source and authored-document checks remain clean; raw logs are not rewritten. Final documentation/evidence scope confirmation follows this receipt before handoff.

See [the implementation record](ui-question-recap-slice.md) and [source/artifact summary](evidence/ui-question-recap/summary.json).
