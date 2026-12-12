# Mobile Push Alerts

Aiden Desktop and `aiden serve` can send encrypted mobile push notifications to paired iPhones and Android phones so approvals, questions, finished runs, Bot asks, and proactive Bot routine updates arrive even while the phone is locked.

## How it works

1. **Opt-in per paired phone (`push:alerts`, Remote API revision 75).** A paired phone negotiates `push:alerts` via `POST /device/capabilities`, generates a 32-byte symmetric preview key on device, and registers its APNs/FCM token, preview key, and alert preferences with `PUT /device/push`. Revoking the device deletes its push registration in the same durable mutation.
2. **End-to-end sealed previews.** Before sending to the relay, the Mac or `aiden serve` seals the visible preview JSON (`<= 2048` bytes) with AES-256-GCM using a fresh 12-byte nonce and AAD `"aiden-push-v1|<kind>|<pairingTag>"`, where `pairingTag` is the first 8 bytes of `SHA-256(key)` as 16 lowercase hex characters.
3. **Stateless Cloudflare Worker relay (`services/push-relay/`).** The relay holds no storage bindings, disables Workers observability, never logs request payloads, and builds APNs/FCM alert copy strictly from fixed per-kind templates (`approval`, `question`, `completed`, `failed`, `bot_needs_you`, `bot_handoff`, `scheduled_run`, `test`, plus `live_activity` for iOS Live Activity updates).
4. **Best-effort delivery & kill switch.** Outbound relay calls go only to the fixed HTTPS origin configured in `main/services/push/push-relay-origin.ts` with `redirect: "error"`, a 5-second timeout, and no retries. Gone tokens (`410`) are removed automatically. Setting `AIDEN_PUSH=0` disables all outbound pushes.

## Owner deployment prerequisites

Unit tests and builds run without live push credentials. Live delivery to physical devices requires the owner to supply an APNs `.p8` key, Firebase service-account JSON, and deploy `services/push-relay/` via `cf deploy`, then set `AIDEN_PUSH_RELAY_ORIGIN` in `main/services/push/push-relay-origin.ts`.
