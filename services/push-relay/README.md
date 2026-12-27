# Aiden Push Relay

Stateless Cloudflare Worker that forwards encrypted mobile push payloads from Aiden Desktop and `aiden serve` to APNs (iOS) and FCM (Android).

## Privacy guarantees

- No storage bindings (no KV, D1, Durable Objects, or R2).
- `[observability] enabled = false` — no Workers logs or traces are retained.
- Alert pushes carry only `{token, kind, thread, pairing, sealed}`; visible alert copy comes solely from fixed per-kind templates (`src/templates.ts`), while real preview text and prompt identifiers travel only inside the end-to-end AES-256-GCM `sealed` blob opened on the paired phone.
- **Explicit Live Activity exception:** Apple delivers APNs `liveactivity` updates directly to ActivityKit without invoking a Notification Service Extension, so `kind: "live_activity"` carries strictly non-identifying coarse status and epoch timestamps (`{v, status, started_at?, updated_at?, final?}`) and rejects any private identifiers (`run_id`, `approval_id`, `question_id`) with HTTP 400.

## Owner setup and deployment

Install the pinned Wrangler toolchain and configure the required secrets:

```bash
cd services/push-relay
npm ci
npx wrangler secret put APNS_KEY_P8
npx wrangler secret put APNS_KEY_ID
npx wrangler secret put APNS_TEAM_ID
npx wrangler secret put FCM_SERVICE_ACCOUNT_JSON
# Required: host-to-relay sender bearer token (fail-closed; must match host AIDEN_PUSH_RELAY_TOKEN)
npx wrangler secret put RELAY_AUTH_TOKEN
npm run deploy
```

To verify the Worker bundle offline without touching Cloudflare:

```bash
cd services/push-relay
npm run check
```

Then set `AIDEN_PUSH_RELAY_ORIGIN` in `main/services/push/push-relay-origin.ts` to the deployed HTTPS origin and supply the matching `AIDEN_PUSH_RELAY_TOKEN` to the Aiden host environment.
