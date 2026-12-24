# Antigravity Runtime Pin Runbook

The Google Antigravity ACP server is pinned in `main/services/antigravity/release.ts` (currently `1.4.3`): version, `dl.google.com` URL, SHA-256, archive size, and exact member byte sizes for `darwin-arm64`, `darwin-x64`, `linux-x64`, and `linux-arm64`.

## Upgrade Semantics
- Aiden never fetches release metadata at runtime; pin bumps ship only with an Aiden release.
- Existing older installs report `update_available` and show **Update Google Antigravity** in Settings → Providers (no auto-update).
- `validateInitialize` (`main/services/antigravity/definition.ts`) requires `agentInfo.version` (after stripping any `agy_acp_server_` prefix) to equal the pin; stale installs refuse to chat until updated.

## Bump Procedure
1. Read `antigravity-acp/agent.json` in `agentclientprotocol/registry` (`raw.githubusercontent.com`) for the version, URLs, and SHA-256s (ignore Windows).
2. Download all four archives from `dl.google.com` into an empty directory, verify `sha256sum` against the registry, and collect exact member byte sizes with `unzip -l` (the registry omits member sizes, so downloading is mandatory).
3. Launch the `linux-x64` server with isolated `GEMINI_HOME` and `TMPDIR` and send one `initialize` request. Verify: name `antigravity-acp`, matching version, `protocolVersion: 1`, `resume` or `loadSession`, and `oauth-personal` auth method. In containers without IPv6, pass `--enforce_kernel_ipv6_support=false` or the server aborts.
4. Update `main/services/antigravity/release.ts`, update the pinned version note in `.memory/antigravity-runtime-pin.md` (and `docs/antigravity.md` if behavior changed), and update only the recorded real-server `initialize` fixture in `main/services/antigravity/definition.test.ts` to the new version (other `"1.3.0"` strings in tests are fake-agent fixtures, not the pin).
5. Run `npm run test:acp`.

## ACP Client Handler Surface
- `AcpConnection` advertises `terminal: false` and intentionally registers no `terminal/*` handlers: a terminal request must stay JSON-RPC `-32601` (Method not found), never the old legacy `null`/`{}` stubs, and the turn continues.
- `fs/*` handlers are registered only when `fileSystem` is advertised and the handler exists; an unadvertised capability answers `-32601` uniformly rather than `-32603`.
- The Rust `AcpConnection` (`rust/crates/aiden-acp/src/connection.rs`) keeps the same rule: a match guard on the advertised capability, and trait defaults that answer `-32601`.

## Manual Verification Gap
- Signed-in chat flows (models list, file routing, session resume) are not covered by the recipe and require a real account on a Mac.
