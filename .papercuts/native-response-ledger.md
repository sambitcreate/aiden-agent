# Native response ledger, 2026-11-06

- Existing chat receipts hash the entire request body. Reusing that helper for responses would admit a changed decision or answer under a fresh key while the first outcome is unknown. Keep response guards separate from immutable intent digests and isolate their files under `pending/responses`.
- Root reported high system load while UI acceptance was active. Root later cleared one narrow run at `CARGO_BUILD_JOBS=1`, with load 39.78/115.18/77.61 before and 35.79/110.60/76.64 after. The 12 pure-ledger tests passed; no lifecycle or timing assertions were run under load.

- Independent review found that readable JSON after failed `fsync` is insufficient for key admission, and syncing only leaf directories misses new ancestor entries. Added an explicit durable anchor and repeatable receipt/ancestor synchronization for both new and reused keys. Boundary-fault fixtures retain the same key while refusing admission until synchronization succeeds. Corrected 16/16 tests passed with default threading and one build job.

- Root found the scan's global retry-age check froze all independent prompts and prevented exact late acknowledgements from retiring old receipts. Reproduced RED by aging only A and attempting B. Moved age to matched retention; valid old records stay counted, exact late completion remains authority/key/intent checked. Focused GREEN17/17, logs `/tmp/rune-response-age-{red,green}.log`.

- A fresh controller cannot recover Unknown from intent-specific admission alone after dropping its answer draft. Added a separate nonmutating presence query that exposes only original-device match, keeps aged receipts visible and treats storage/lock errors as errors rather than false absence. No key allocation or admission occurs during hydration. Eight before/after filesystem fixtures and all 17 prior admission fixtures passed in the coordinated 25/25 default-threaded narrow run.
