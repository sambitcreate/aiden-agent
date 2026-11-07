# Recurrent CLI TLS failure

- 2026-11-07T16:33:35.636964+00:00: Root canonical b80 failed the Remote HTTPS parity case with CERT_SIGNATURE_FAILURE under reported healthy load. Its local request helper has no existing exact-handshake observer, although serve-startup and embedded fixtures do. Cleanup removed the original certificates again; the log cannot identify the request ordinal. Preserve original canonical log and source identity, then add public-only CA/peer capture at this exact helper before any focused rerun. Cause remains unknown.

- Approved exact parity instrumentation now reuses the observer. It clones CA bytes and adds byte bounds; previously it held the caller buffer and only bounded certificate count. Strict self-test passed. A note append initially used the CLI cwd rather than checkout root, failed without changing the note, and was corrected. No production changes.

- The one authorized instrumented original case passed in 2357.865167 ms after clean source review. It supplied no failed-handshake material; do not treat this as a fix or erase the original canonical failure. No further execution.
