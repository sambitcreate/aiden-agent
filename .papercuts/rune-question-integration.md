# Native question integration

- Guessed two backend log filenames that differed from the author's actual names. Use tracked or ignored-file discovery before reading evidence paths; no runtime conclusion followed from those failed reads.
- Current pinned Rune does not expose current focus through poll Tx, so a read-only focused() check there cannot authorize focus stealing. The unapplied patch uses an atomic conditional focus request instead.

- Completed subagents require `followup_task` to resume execution; `send_message` only queues a message. Corrected the controller-review dispatch before any test was lost.
- Broad evidence inventory output was truncated; constrain discovery to owned record names and avoid recursively listing captured images when finding reports.
