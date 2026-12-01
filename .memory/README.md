# Project Memory

Subsystem-scoped operational playbooks and non-obvious engineering gotchas. Code, tests, and [`docs/`](../docs/README.md) are the primary source of truth — keep entries here focused on durable invariants, subtle pitfalls, and operator runbooks that cannot be read trivially from code.

**Retention rule:** Do not add per-PR diaries, dated incident logs, phase trackers, or copies of `docs/*.md`. Update the relevant subsystem playbook below when a lasting gotcha or invariant changes, and delete entries once the underlying trap is gone.

## Subsystem Playbooks

| Playbook | Covers |
| --- | --- |
| [`bots.md`](bots.md) | Durable Bot runtime locks/deadlocks, capability fingerprints, APFS roots, pause/rules/plans/allow-list, Bot memory, messaging, routines, Telegram ingress, Bot browser credential boundary, Bot computers (Lume), Bot bubbles |
| [`pi-runtime-and-prompt-cache.md`](pi-runtime-and-prompt-cache.md) | Pi 1.6.0 pin/overrides, prompt-cache byte-stability, breakpoints, Codex transport, compaction continuations, tool loading, protected agent configs, foreground file bounds, timeline cap, usage/spending limits |
| [`subagents-and-proactivity.md`](subagents-and-proactivity.md) | Subagent time limits & helper transcripts, `child_chats` lineage/taint/schema DoS bounds, `/goal` & `/until` window rounds, follow-through notices, keep-awake, PR follow, scheduled triggers, ask-user recaps |
| [`desktop-lifecycle-and-teardown.md`](desktop-lifecycle-and-teardown.md) | Quit deadline budgets, hung-renderer unload guard, child-process/PTY teardown, Git display reads & worktree creation, missing workspace folders, atomic stores, split Remote stream journal, Settings → Storage |
| [`security-and-approvals.md`](security-and-approvals.md) | Private storage & symlink defense, parent `edit_file`/`write_file` mutator, MCP stdio sealing, transcript external images, remembered approval scopes, card metadata isolation, Remote admission, crash allowlist & analytics opt-out, Keychain & GitHub rate-limit governor |
| [`antigravity-runtime-pin.md`](antigravity-runtime-pin.md) | Step-by-step runbook for bumping the pinned Google Antigravity ACP runtime |
| [`remote-and-cli.md`](remote-and-cli.md) | `packages/cli` bundle & externals, `aiden serve` / Tailscale / login service, durable Remote operations & ambiguity contract, HTTP gzip/ETag, 32-token feature budget, desktop multi-host failover & clone, cross-machine images, lazy workspace browsing, no-Xcode macOS Git |
| [`ios-client.md`](ios-client.md) | Swift actor cache/response/deletion ownership, stream recovery, cache-first Home & transcript windowing, model preference authority, run alerts & ActivityKit Live Activities, UI/media & XCTest isolation pitfalls |
| [`android-client.md`](android-client.md) | JVM MockWebServer DNS & Compose sheet-Back test traps, navigation & predictive back, adaptive layout pins, M3 theme roles & solid fills, optimistic loading, shared model picker, provider logos, localization |
| [`streaming-and-performance.md`](streaming-and-performance.md) | Overlapped startup & IPC admission gate, lazy externals, delta/PTY batching, renderer clocks & offscreen pause, desktop/iOS/Android scroll-follow & settle-in-place, browser throttling & PiP, Android draft recomposition |
| [`ui-and-design-gotchas.md`](ui-and-design-gotchas.md) | Keyboard-only focus rings, layer stack & Escape, focus return & tooltips, cmdk/picker caps, Reduce Motion & activity marks, composer mentions/history/Steer, terminal fill layout, chat visibility/Inbox/fork/Quick Chat/Agent Slider, axe & lint ratchets |
| [`design-mode-and-visuals.md`](design-mode-and-visuals.md) | `aiden-design:` grants/containment/offline renderers, React Flow/co-edit/Tweaks pitfalls, inline generative UI HTML/JS scanner & theme bridge, workspace artifact argv pipelines, Image Generation & Create Images invariants |
| [`dictation-history.md`](dictation-history.md) | Dictation History store (retention, caps, starred, audio policy), the pill's capture reports and Retry as a new coordinator operation, History-page retry and WebM decoding |
| [`voice-live-and-dictation.md`](voice-live-and-dictation.md) | Aiden Live voice-fence anti-injection & voice approval arming, mic handoff, on-device STT worker lifecycle (`transcribe-cpp`, `sherpa-onnx`), Secure Input probe & atomic macOS paste timeout, keyboard dispatch |
| [`mcp-connectors-and-hooks.md`](mcp-connectors-and-hooks.md) | Loopback Aiden MCP server, MCP client authority/OAuth early refresh/stdio secrets/resources, iMCP Mac app connector, hooks runtime/fail-closed guards/settings, Web Search key pool & `web_fetch` extract bounds |
| [`devices-and-browser.md`](devices-and-browser.md) | iOS Simulator & Android Emulator hub quirks, 3D viewer & iPhone Duo GLB lighting, MJPEG still-frame repeat, mobile viewer scope, SSH hosts & standalone Node discovery, Workspace Browser cancellation/incognito/Element Grab, Form Fill fail-closed blockers |
| [`ci-and-e2e.md`](ci-and-e2e.md) | CI area routing, 5-job macOS concurrency cap, test registry invariants, macOS E2E ReportCrash startup hang trap, Cua Space E2E runner & disk trim, packaging size & runtime dependency checks |
| [`linux-and-packaging.md`](linux-and-packaging.md) | Linux `install.sh` GitHub attestation, `.deb`/`.rpm`/AppImage in-app updates & `pkexec` helper, custom title bar / window controls, Aiden Live on Linux (Wayland portal vs X11) |
