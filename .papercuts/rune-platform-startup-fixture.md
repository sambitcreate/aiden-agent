# Startup cancellation fixture publication

- UI full Rust run failed59pass/1fail with empty PID parsing in unchanged host startup-cancellation test. The child created the visible PID path before buffered content was closed; the parent treated existence as readiness. Publish the closed PID file with a same-directory atomic rename. Preserve cancellation, reaping, unrelated-process and deadline assertions. No production lifecycle change. Source failure: shared requests/ui-startup-cancellation-flake.md and UI dist/ui-chat-slice/rust-tests.log.
