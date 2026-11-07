# Desktop journey round papercuts

- Search-indexed OpenCode Desktop paths described the older sidecar layout. Pin the live upstream commit and inspect its current lifecycle/service modules before using architecture claims.
- Long memory/source reads exceeded output limits. Query bounded symbols and small ranges, and inventory filenames before opening guessed paths.
- Scratch workspace is not Desktop No workspace. The latter has hidden per-chat records and lifecycle semantics; do not relabel scratch as an equivalent UI port.

- Independent review found that navigation-bound workspace creation also needs catalog request freshness after adoption. Preserve the failing delayed-old-catalog schedule; fence success and error callbacks with the same generation.

- Reserving heavy-test windows before a diagnostic is runtime-ready delayed independent UI work. Reserve only after source review and matching artifacts are ready; distinguish CPU builds from a short network-isolation window.

- Shared shortcut extraction needed the ui module alias as well as its glob import; the first production compile caught it. A transport command was launched before that failure was inspected and used retained debug SHA7d81169d, so debug-transport.log is explicitly stale and excluded from acceptance. The corrected build gates the next launch on successful compilation and records the binary digest; use debug-build-corrected.log/debug-transport-current.log instead.

- Simulator runtime27.1 lists only iPhone Duo support, so creating iPhone17Pro failed before any tests/device existed. Select a device/runtime pair from supportedDeviceTypes rather than assuming every available iOS runtime supports the chosen phone.

- Android tests need explicit task environment in this isolated worktree: system java_home has no registered JDK, so use Android Studio's bundled JBR; sdk.dir is intentionally not copied, so set ANDROID_HOME to the existing device-local SDK. The first attempts stopped before test execution; no test timeout/assertion changed.

- Composed review caught realistic offline workspace paths that production could not supply through its redacted Remote DTO. Use the existing owned private status response for local presentation and test both arrival orders and remote isolation.
- Native folder selection exposed a different real trimmed sibling: trimming an absolute path changed its filesystem identity. Preserve exact paths, seed an existing first project plus a whitespace-named second project, and test mounted path search/reopen without an extra Select override.
