# CLI reconciliation gate repairs

- Original default Remote startup TLS failure removed its temporary profile during cleanup, so no certificate bytes survived. Preserve synthetic certificate evidence before cleanup and verify independently; do not infer a trust cause from the single error code.
- Large checkpoint merges print thousands of file summaries. Use quiet merges after verifying the exact allowed target; this repair merged the authorized candidate cleanly and keeps the accepted-baseline distinction in host.md.

- Diagnostic profiling confirmed repeated full runtime construction in Bot inventory authority reads. Inventory now refreshes serialized offline state per read without reconstructing it, and keeps failures visible instead of returning prior DTOs.

- Review reproduced ignored SDK `refresh.errors` and native Concentrate models surviving removal of their persisted cache entry. Inventory now rejects failed passes and invalidates runtime reuse on catalog content changes.
- The SDK creates `models-store.json` with `{}` during its first read. A before/after snapshot check initially treated that ordinary empty-store creation as a concurrent edit; missing stores now use the exact empty-document content identity while unreadable stores still fail.

- Corrected canonical CLI run again missed the unchanged Bot reply deadline. Beta's answer was persisted but its reply effect had not been submitted to Alpha by the assertion. Retained the new synthetic profile and log; inventory reuse alone is not sufficient performance evidence.

- Ambient messaging authority scans opened128home skill files per snapshot. Moved the exact journey into an owned-HOME child and added synthetic global-skill edit/delete revocation coverage; production discovery stays enabled.
- Controlled timing ran under host load~941 on18logicalCPUs and cannot support optimization acceptance. Its late missing `readdirSync` fixture import was corrected; that execution remains failed and no further validation ran under this contention.

- Source review found the TLS self-test's synchronous supplemental OpenSSL probe blocked its in-process listener for5s. Changed that bounded probe to asynchronous execution; runtime confirmation waits for root's resource authorization.
- Three trailing-whitespace lines in the retained verbatim hermetic failure log are intentionally preserved. Source/fixture whitespace checks were clean before evidence import; do not claim every retained raw log passes `git diff --check`.

- Root resumed sequential runtime validation after host load fell to~15. Corrected probe and owned-HOME fixtures pass, followed by one canonical260pass/0fail/3macOSPTYskip run. Keep the old failures visible; this green run does not identify the fresh-profile TLS cause.
