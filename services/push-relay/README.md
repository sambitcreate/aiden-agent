# Aiden Push Relay

Stateless Cloudflare Worker that forwards encrypted mobile push payloads from Aiden Desktop and `aiden serve` to APNs (iOS) and FCM (Android).

## Privacy guarantees

- No storage bindings (no KV, D1, Durable Objects, or R2).
- `[observability] enabled = false` — no Workers logs or traces are retained.
- Visible alert copy comes solely from fixed per-kind templates (`src/templates.ts`); real preview text travels only inside the end-to-end AES-256-GCM `sealed` blob opened on the paired phone.

## Owner setup and deployment

Set the required secrets with the Cloudflare CLI (`cf`):

```bash
cd services/push-relay
cf secret put APNS_KEY_P8
cf secret put APNS_KEY_ID
cf secret put APNS_TEAM_ID
cf secret put FCM_SERVICE_ACCOUNT_JSON
# Optional: require Authorization: Bearer <token> on POST /v1/send
cf secret put RELAY_AUTH_TOKEN
cf deploy
```

Then set `AIDEN_PUSH_RELAY_ORIGIN` in `main/services/push/push-relay-origin.ts` to the deployed HTTPS origin.
