# Rune daily-chat slice papercuts

- 2026-11-06: The initial paired capture left Electron Send hovered and its textarea focused, while Rune was at rest. New captures explicitly use a neutral pointer and unfocused editor; old Round0 records remain history.
- 2026-11-06: Rune Kit TextArea fixes line height at17.5pt despite Aiden input metrics14/21. Scoped composer now reuses native text_input/on_edit/auto_grow directly, preserving the existing key path and Return semantics.
- 2026-11-06: Electron Linux reserves classic scrollbar space, shifting the paired default column4.5px and narrowing its minimum composer by11px. Native overlay scrolling does not need that reserved space. Record it as a platform difference; do not hardcode a Linux scrollbar into Mac layout.
- 2026-11-06: Focused disabled-editor test failed after the first adapter change because on_edit was still bound while disabled. Match the old kit EditActs safeguard by omitting all write/key/submit bindings for a disabled field, then rerun the behavioral test.
- 2026-11-06: verify-transport.mjs failed before fixtures under system Node26.12.1 because stripTypeScriptTypes no longer accepts transform mode. Run the unchanged harness with the installed pinned Node22.23.4 runtime. Root-owned runner/docs compatibility follow-up requested; no assertion weakened.
- 2026-11-06: A direct blank-area click test found the expanded64px editor surface only focused on its first line. Give the native text input its own64px minimum hit area; the test then focuses/pastes correctly below the line.
- 2026-11-06: Final full Rust run59passed/1failed in unchanged host startup-cancellation test at host.rs525, parsing an empty PID file. Exact failure shared with root/platform; one targeted rerun only. All26UI tests passed.
