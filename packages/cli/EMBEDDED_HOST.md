# Rune embedded host

`dist/app/embedded-host.js` is a private child-process entry for Rune. It reuses the CLI's runtime and shared Aiden Remote API. It is not a public CLI command or an interactive terminal mode.

The parent launches its bundled Node with an explicit private `AIDEN_CODING_AGENT_DIR` and `AIDEN_CONFIG_DIR`, an allowlisted environment, and private stdin/stdout pipes. No credentials belong in arguments. The entry disables Pi telemetry, version checks and Aiden analytics before loading the runtime. It changes its working directory to the profile and excludes real-home Bot skill discovery. Workspaces and providers require explicit user setup; creating a workspace grants the existing `ask` permission.

Remote binds HTTPS only to `127.0.0.1`. It never advertises Bonjour, resolves LAN hostnames, inspects Tailscale, opens a plaintext companion listener, offers pairing windows, or returns peer discovery routes. The launch credential is delivered only over stdout. Stale private-profile devices are revoked before listening; the current device is revoked during shutdown. EOF, stdin errors, output errors, SIGINT, SIGTERM and SIGHUP invalidate auth ownership and drain the server. After SIGKILL, the next launch clears the stale device while acquiring the existing exclusive profile lease.

For a host whose event loop cannot drain, the native supervisor can invoke the internal `embedded-host.js --cleanup-owned-mcp <expected-pid>` helper with the same isolated environment before force-stopping its still-live, unreaped child. The helper verifies the exact recorded Node/entry invocation, live profile owner and held lease, then kills only recorded MCP process groups that still contain a direct child of that host. It never stops the host, clears the profile, or signals an unrelated recorded group; failed ownership verification returns nonzero. This argument is not a public CLI command.

The parent must supervise the exact child, validate protocol version and the loopback endpoint, keep credentials out of webview storage and logs, and stop the child when its application exits. The profile belongs exclusively to this embedded host. Never point this entry at an existing desktop or CLI profile.

## Protocol version 1

Transport is UTF-8 NDJSON. Frames are limited to 65,536 bytes, with at most 32 pending requests and 1 MiB queued output. Invalid framing closes the channel. Command errors return a fixed message without backend exception text. Auth errors use the shared auth coordinator's classified messages.

The startup frame is `{type:"ready",protocolVersion:1,connection:{endpoint,instanceId,deviceId,displayName,serverSpkiSha256,trust:{mode:"private-ca",caCertificateDerBase64},capabilities},credential}`. The credential grants the existing legacy, progress and desktop host capabilities. It does not grant Bot or simulator extensions. The embedded host omits the optional speech API because Rune does not bundle its native voice runtime.

Requests are `{id,method,params}`. IDs are 1–80 ASCII letters, digits, underscores or hyphens and must be unique among pending requests. Every request receives `{type:"response",id,result}` or `{type:"response",id,error:{code:"request_failed",message}}` unless the channel closes.

| Method | Params | Result |
| --- | --- | --- |
| `status` | `{}` | `{providers:[{id,name,authTypes,configured}],workspaces}`; no credentials |
| `workspace.add` | `{path}` | Existing workspace projection; default permission `ask` |
| `workspace.scratch` | `{}` | New scratch workspace projection; permission `ask` |
| `auth.start` | `{providerId,authType,flowId}` | Immediate `{started:true}` |
| `auth.respond` | `{providerId,authType,flowId,promptId,value}` | `{accepted:true}` |
| `auth.cancel` | `{providerId,authType,flowId}` | Shared coordinator cancellation result |
| `shutdown` | `{}` | `{stopping:true}`, then drain and exit |

`authType` is `api_key` or `oauth`; `flowId` is a UUID v4. Shared auth notifications are `{type:"auth",channel,value}`, with channels `providers:auth:prompt`, `providers:auth:event`, `providers:auth:done` and `providers:auth:error`. External links are `{type:"open_url",url}`; the child never launches a browser. API keys are validated before the shared coordinator commits them. Provider catalog refresh is permitted only as part of the explicit successful sign-in operation.

Run `npm run build`, then `node --test tests/embedded-host.test.mjs`. The focused suite exercises framing/error redaction, parent EOF, auth cancellation, real private-CA HTTPS, clean setup, graceful revocation, crash recovery and relaunch credential rejection. A disposable local OpenAI-compatible inference fixture also drives a selected model through chat creation, the real agent, turn SSE and persisted history after restart; it uses no live credential or production profile.

The Round 0 portable comparison in that registered suite runs the same independent synthetic consent, streamed reply, Stop and restart/history expectations against direct daemon calls and the embedded HTTPS process. Run only that comparison with `node --test --test-name-pattern='Rune Round 0' tests/embedded-host.test.mjs` after building. Its controlled auth-backend fixture checks owner invalidation separately. The [host catalog](../../docs/plans/rune-port/host-contracts.md) records the exact source refs, discovery command and untested variants. This comparison is not an Electron-reference, Rune UI, real-provider or full-parity acceptance run.

The follow-up [response contracts](../../docs/plans/rune-port/host-response-contracts.md) execute question/scoped-approval and stale-response cases at the shared-service boundary. Their explicit historical runner is `node packages/cli/scripts/rune-response-compare.mjs /tmp/rune-response-comparison.json` from the repository root. It does not add question or scoped-approval support to this embedded entry.
