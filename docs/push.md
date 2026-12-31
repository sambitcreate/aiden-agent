# Mobile Push Alerts

Aiden Desktop and `aiden serve` include the host push pipeline, stateless relay Worker, and Remote API revision 76 contract for encrypted mobile push notifications to paired iPhones and Android phones so approvals, questions, finished runs, Bot asks, and proactive Bot routine updates can arrive while the phone is locked.

## Current status

Host push fan-out, the stateless Cloudflare Worker relay (`services/push-relay/`), Remote API revision 76 (`push:alerts`), and cross-platform AES-256-GCM sealing/client DTOs are implemented and gated off by default while `AIDEN_PUSH_RELAY_ORIGIN` is empty. End-to-end mobile OS push registration (iOS APNs entitlement + Notification Service Extension + Live Activity push token registration, and Android Firebase `FirebaseMessagingService` + manifest/Gradle wiring) and live relay deployment remain in the live-push activation follow-up tracked in [`docs/plans/mobile-push-relay-plan.md`](plans/mobile-push-relay-plan.md).

## How it works

1. **Opt-in per paired phone (`push:alerts`, Remote API revision 76).** A paired phone negotiates `push:alerts` via `POST /device/capabilities`, generates a 32-byte symmetric preview key on device, and registers its APNs/FCM token, preview key, and alert preferences with `PUT /device/push`. Revoking the device deletes its push registration in the same durable mutation. Live Activity token registration (`PUT /device/push/live-activities/{runId}`) requires an active iOS push registration.
2. **End-to-end sealed previews.** Before sending to the relay, the Mac or `aiden serve` seals the visible preview JSON (`<= 2048` bytes) with AES-256-GCM using a fresh 12-byte nonce and AAD `"aiden-push-v1|<kind>|<pairingTag>"`, where `pairingTag` is the first 8 bytes of `SHA-256(key)` as 16 lowercase hex characters.
3. **Stateless Cloudflare Worker relay (`services/push-relay/`).** The relay holds no storage bindings, disables Workers observability, never logs request payloads, and builds APNs/FCM alert copy strictly from fixed per-kind templates (`approval`, `question`, `completed`, `failed`, `bot_needs_you`, `bot_handoff`, `scheduled_run`, `test`).
4. **Explicit Live Activity privacy exception.** Because Apple delivers APNs `liveactivity` updates directly to ActivityKit without running a Notification Service Extension, `kind: "live_activity"` carries only non-identifying coarse status and epoch timestamps (`{v, status, started_at?, updated_at?, final?}`) and never carries private `run_id`, `approval_id`, or `question_id` identifiers (those stay inside end-to-end sealed alert pushes).
5. **Best-effort authenticated delivery & kill switch.** Outbound relay calls go only to the fixed HTTPS origin configured in `main/services/push/push-relay-origin.ts` authenticated with `Authorization: Bearer <AIDEN_PUSH_RELAY_TOKEN>` (matching the Worker's required `RELAY_AUTH_TOKEN` secret; both the host sender and the Worker fail closed when unset), with `redirect: "error"`, a 5-second timeout, and no retries. Gone tokens (`410`) are removed automatically only when the stored token still matches. Setting `AIDEN_PUSH=0` disables all outbound pushes.

## Owner deployment prerequisites

Unit tests and builds run without live push credentials. Live delivery to physical devices requires the owner to supply an APNs `.p8` key, Firebase service-account JSON, and `RELAY_AUTH_TOKEN`, deploy `services/push-relay/` via `npm ci && npx wrangler secret put ... && npm run deploy`, set `AIDEN_PUSH_RELAY_ORIGIN` + `AIDEN_PUSH_RELAY_TOKEN`, and ship the mobile OS push registrar/receiver follow-up (iOS NSE + Android Firebase).

## In the Rust app

All of it is off too while the relay origin is empty. The origin is a constant, `PUSH_RELAY_ORIGIN` in `rust/crates/aiden-remote-server/src/push/client.rs`; tests use a loopback relay.

A phone hears about a Bot message even when that Bot's chat is in front on the computer: that skips the computer's own banner only. Quiet hours and the daily limit still apply to both.

In the Rust app, the desktop and `aiden serve` both send alerts, and only while Remote Access is on and its listeners run: not after a relaunch with it off, nor when it could not start. Turning it off or quitting closes the connection of a send in flight; a request the relay has already read still counts. A revoked phone gets nothing after a send that had already started. A run alerts by its chat's title, and never for a Bot's chat or a chat phones cannot see. On `aiden serve`, a finished routine goes through the Bot's delivery log and waits for its quiet hours and daily limit as on the desktop; what waited is sent when they end, or at the next start with Remote Access on. Bots there raise no "Needs you" cards, so only runs and routines alert.
