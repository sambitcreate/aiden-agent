# CLI reconciliation gate repairs

- Original default Remote startup TLS failure removed its temporary profile during cleanup, so no certificate bytes survived. Preserve synthetic certificate evidence before cleanup and verify independently; do not infer a trust cause from the single error code.
- Large checkpoint merges print thousands of file summaries. Use quiet merges after verifying the exact allowed target; this repair merged the authorized candidate cleanly and keeps the accepted-baseline distinction in host.md.

- Diagnostic profiling confirmed repeated full runtime construction in Bot inventory authority reads. Inventory now refreshes serialized offline state per read without reconstructing it, and keeps failures visible instead of returning prior DTOs.
