# Daemon question adapter papercuts

- The shared question helper returns a PiAgentRuntimeExtension, while the daemon loads InlineExtension factories. Register the existing AgentTool through a thin adapter instead of copying its schema or execution logic.
- Daemon extensions currently depend on folder memory being present, and tool completion drops result details. Question eligibility and its recap must be handled independently so scratch/folder chats behave consistently.
- Initial guessed Remote and Android paths produced failed searches. Use the owning aiden-remote modules and locate the Android client under sbtbiswas/AidenOnTheGo before reading consumers.

- The first E2E attempt stopped at parse time because a cleanup flag and Stop case both used `stopped`; renamed the flag and checked fixture syntax before running it.
- A later E2E pass reached expiry but failed its excluded-owner setup: issueDevice returns `{credential, device}`, not a top-level id. Fixed the fixture's owner/revocation references.
- TLS evidence listeners accumulated on reused keep-alive sockets. Capture already-secure peers immediately and use a one-shot secure listener for fresh handshakes; do not raise listener limits.
