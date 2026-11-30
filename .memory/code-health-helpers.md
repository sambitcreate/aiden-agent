# Code health: shared main-process security helpers (MAIN-39, MAIN-40)

Branch `refactor/code-health-helpers` (2026-10). Audit findings MAIN-39 (dead code) and MAIN-40 (duplicated helpers).

## Shared helpers in `main/shared/`

- `guards.ts` (Node-free, shared across `main/`, `renderer/` and CLI via relative `.js` imports): `isRecord`, `isPlainObject`, `snapshotPlainDataRecord` (enumerable own string data properties only, preserving `"__proto__"` via `Object.defineProperty`), `hasExactKeys(record, required, optional)` (own keys only, no unknown keys; accepts `Iterable<string>`).
- `plain-record.ts` (Node-only): `isUnproxiedPlainObject`, `snapshotPlainRecord`, `snapshotExactPlainRecord` — pairs `node:util` `types.isProxy` rejection with `guards.ts` for durable/IPC boundaries. Enforced across `main/` and `renderer/` by `no-local-structural-guard` in `scripts/check-aiden-rules.mjs`.
- `path-containment.ts`: `isPathInside(root, candidate, { allowRoot, pathApi })`, `assertPathInside`, async `resolveRealPathInside` (realpaths both sides, so symlink escapes are caught). Uses `path.relative`; rejects `..`, `../x` and absolute (cross-drive) results but accepts in-root names like `..cache`. Use `allowRoot: false` where the root itself must not be a target.
- `redaction.ts`: `CREDENTIAL_TOKEN_PATTERNS` (one table), `redactCredentialTokens(text, placeholder)`, `redactUrlCredentials(text)` (userinfo and token-like query params). Callers keep their own placeholder and any local path or keyword rules.
- `bounded-body.ts`: `readBoundedBody(response, { maxBytes, signal?, errors })`. Rejects a declared oversize and cancels; counts streamed bytes; rejects non-byte chunks; cancels on any error; releases the lock; optional abort race. Callers keep their own error types and messages; omit `errors.missingBody` to read a missing body as empty.
- `process-group.ts` (2026-10, branch `claude/audit-fix-shell-git`): `processGroupExists`, `signalProcessGroup`, `createProcessGroupTerminator(child, { killGraceMs })` (SIGTERM to the group, SIGKILL after the grace period to anything left; `finished()` waits for the group, not just the leader), `waitForChildExit(child, { drainMs, onPipesHeld })` (settles `drainMs` after exit when a descendant still holds stdout) and `decodeCappedUtf8`. Used by `bounded-shell-command.ts` (run_command), `schedule-script.ts`, `git.ts`, `git-clone-runner.ts` and `github-pull-request.ts`.
- `strict-json.ts`: `scanStrictJson(serialized, { maxDepth, maxObjectKeys, rejectLoneSurrogates, rejectNonFiniteNumbers, onInvalid })` and `isValidJsonString(value)`. Shared RFC 8259 scanner rejecting duplicate object keys (including escaped-equivalent spellings), enforcing nesting and cumulative object-key bounds, and optionally rejecting unpaired UTF-16 surrogates and non-finite numbers. Used by `aiden-remote-protocol.ts` (`parseAidenRemoteJson`) and `subagents/subagent-run-store-core.ts` (`assertUniqueJsonObjectKeys`).
- Tests: `test:main-shared` script and the `core-git` CI lane.

## Web search

- `main/services/web-search-adapter-kit.ts`: pure shared primitives across standalone cores and JSON adapters — `isRecord` re-export, UTF-8/code-point measurement and slicing (`utf8ByteLength`, `codePointLength`, `sliceCodePoints`, `sliceUtf8`), response decoding (`decodeWebSearchBody`), whitespace/length normalization (`boundWebSearchText`), credential-free URL checks (`normalizeWebSearchSourceUrl`, `validateWebSearchResultUrl`), query/count/API-key validators, HTTP/transport error classification, and MCP SSE + formatted-result parsers (`parseWebSearchMcpCandidates`, `parseWebSearchFormattedResults`).
- `main/services/web-search-json-adapter.ts`: shared bounded JSON transport plus `extractWebSearchApiKeyCredential`, `freezeWebSearchJsonRequest`, `collectUniqueWebSearchResults`, `createWebSearchResultCollector`, and opt-in `allowOriginScopedPath` endpoint matching (used by Jina Search).

## Peer host

`peer-host-service-main.ts` stores credentials through `secureStorage` (Linux backend allowlist, fails closed), not raw `safeStorage`.

## Not migrated yet (follow-ups)

- `git.ts` path-containment sites and `managed-worktree-admission.ts` / `browser/files.ts` (they return relative paths with custom errors).
- `advisor-context.ts` `redactAdvisorText`: vendored into the CLI with a drift test; the CLI bundle branch removes the vendor copy.
- `web-search-response.ts` and `models-dev-cache-core.ts` bounded readers (provider-specific errors and abort semantics).

## Dead code (MAIN-39)

Removed unused exports with `npx knip` (not a dependency), checking imports, build scripts, IPC, preload, the CLI and `scripts/`. Kept on purpose: `parseAidenRemotePendingQuestionResponse` (protocol), `FORM_FILL_CONTEXT_BYTES`/`FORM_FILL_OPTION_BYTES` (Swift contract), `subagentBackgroundEnabled` (rollback flag), pi-vcc vendor, durable-jobs, and files owned by in-flight branches.
Orphan tests: `background-subagent-coordinator-v2.test.ts` registered; `scripts/subagent-inference-worker-smoke.test.mjs` given the standalone `test:subagent-worker-smoke` script (needs a build and Electron).
Desktop IPC caller reachability (`main/handlers/ipc-contract.test.ts`) also verifies every method exposed on `renderer/lib/ipc.ts` (including `ipc-voice.ts` and `bot-peers-api.ts`) and `renderer/preload.ts` has a production caller in `renderer/` or an explicit `DESKTOP_IPC_CALLER_ALLOWLIST` entry, closing the grouped-export gap where `knip` treats an entire `*Api` object as live when any sibling property is called.
