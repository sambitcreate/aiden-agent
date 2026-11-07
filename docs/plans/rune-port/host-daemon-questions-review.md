# Daemon question backend review

The fresh Sol/high reviewer inspected feature source `473dcc19b135c3d08de79f2c8dff7cb06d6e7492` against accepted checkpoint `45534bc4fcf4afcc75a9b1e034b251ac5bbe2eab`. The reviewer independently passed four original component cases and the actual built embedded question case. It found two actionable issues:

- P2: the existing generation watchdog could abort a default question before the shared question deadline, preventing its expiry continuation.
- P3: an older CLI guide paragraph still listed structured questions as unavailable.

Root approved keeping the fixed 300000 ms active generation budget and suspending it only during registered eligible question waits. Correction `34965c70dd55d0dd3345cbc936ca245847bb708b` implements owned wait tokens, monotonic remaining-time accounting, overdue refusal and permanent abort disposal. It also fixes the guide contradiction. A genuine actual-daemon/Pi virtual-clock failure against the old bundle, followed by the corrected passing result, is retained with the evidence. No shared question deadline changed.

The same reviewer checked the immutable correction against the original feature commit and reported no actionable findings. It independently passed 12 component/budget cases and an isolated actual-daemon default-clock case, including expiry, one continuation and persisted expired recap. It verified that source hashes match the correction evidence. The worktree was clean. It did not repeat the full real-time journey, canonical CLI or mobile gates.

The lane subsequently completed canonical CLI and focused native consumers on unchanged production source and tests. [Final validation](evidence/daemon-questions/validation-final.json) records the counts, source hashes, configuration skips and limits. Final docs/evidence commit confirmation is a source/evidence identity check, not another runtime run. Root owns combined Rune integration and live UI acceptance.
