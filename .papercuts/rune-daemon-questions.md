# Daemon question adapter papercuts

- The shared question helper returns a PiAgentRuntimeExtension, while the daemon loads InlineExtension factories. Register the existing AgentTool through a thin adapter instead of copying its schema or execution logic.
- Daemon extensions currently depend on folder memory being present, and tool completion drops result details. Question eligibility and its recap must be handled independently so scratch/folder chats behave consistently.
- Initial guessed Remote and Android paths produced failed searches. Use the owning aiden-remote modules and locate the Android client under sbtbiswas/AidenOnTheGo before reading consumers.

- The first E2E attempt stopped at parse time because a cleanup flag and Stop case both used `stopped`; renamed the flag and checked fixture syntax before running it.
- A later E2E pass reached expiry but failed its excluded-owner setup: issueDevice returns `{credential, device}`, not a top-level id. Fixed the fixture's owner/revocation references.
- TLS evidence listeners accumulated on reused keep-alive sockets. Capture already-secure peers immediately and use a one-shot secure listener for fresh handshakes; do not raise listener limits.

- Fresh review found the old five-minute generation watchdog starts before the new question deadline, so a default question could be aborted before expiry. Root policy decision is needed to preserve the active-processing budget while honoring bounded input waits; no timeout increase or test override is being used to hide it.
- A long CLI guide paragraph still listed questions as unavailable above the new support section. Corrected that sentence; use bounded per-line search context so long paragraphs do not disappear from truncated search output.

- The first virtual-clock oracle measured remaining time after a network pump advanced the clock by 1 ms. Record publication time and assert the exact shared deadline from that point; retain the failed fixture log separately from the genuine old-bundle failure.
- A negative Node test-name pattern also matched the file ancestor and selected the full child journey. Use positive case-name filters; the actual corrected run passed all 13 cases, including the real 30-second expiry.

- iOS 27.1 rejected a dedicated iPhone 17 simulator as an incompatible device/runtime pair. Created the owned simulator using the installed compatible iOS 26.5 runtime instead. No test had started and no existing simulator was changed.

- The iOS selector generator tracked classes but missed `extension AidenChatTests`, assigning eight question draft/grammar methods to Appearance. Xcode silently ran zero for those selectors. Audited executed test names, corrected the eight selectors, and ran only the missing cases against the existing build. Initial Remote/phase0 plus six question cases remain valid.
