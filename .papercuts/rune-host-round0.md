# Rune host Round 0

- CLI-only `npm ci` succeeds, but `npm --prefix packages/cli run build` cannot resolve imports owned by repository-root dependencies. Shared main/services imports resolve from root, so this checkout also needs its own root lockfile install. No shared node_modules workaround used.
- Backend handlers live in `main/handlers`, not `main/ipc`; Remote routing is in `aiden-remote-router.ts`, not a server/API-named module. Use the tracked-file inventory before guessing module paths.
- Injected IPC registrations also use `deps.handle` and bare `handle`; a scan limited to `ipcMain.handle` undercounts the contract. The inventory now records these and marks computed expressions unresolved.
- Remote projects chat `content` as `text`, stream terminal state as `done`/`error`, and deltas as `text_delta` with `payload.text`. The first fixture used daemon field names; it now maps the documented DTO explicitly.
- Owner invalidation intentionally suppresses late auth completion. The initial fixture incorrectly waited for a done event after invalidation; it now verifies no late event and no credential commit after shutdown.
- Fresh review caught two oracle false positives: cleanup shutdown could hide broken auth invalidation, and equal request counts could hide a shared duplicate Stop request. Assertions now precede cleanup and use an independent three-request budget. Review also caught exported variable declarations missing from the AST catalog; those bindings are now included.
- Historical composition bundles must normalize the entry path before matching the current fixture; esbuild supplies a leading ./ even when the declared path omits it.
- Node built-ins can use bare fs/promises/path spellings. The historical loader now checks Node's builtin inventory, and uses each ref's fail-loud CLI Electron stub for the unused default-storage path. Every exercised store still has an explicit disposable root.
- DataStore caches load results. Recreating only a rule book or stream service around an existing store is not disk-reopen evidence; response fixtures now create fresh stores and journals before every restore check.
