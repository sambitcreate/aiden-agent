# Mobile push alerts

A paired phone can hear about approvals, questions, finished runs, Bot asks and Bot routine updates while it is locked. The computer seals the words with a key only that phone holds and sends them through a small relay that keeps nothing.

## Status

The sender, Remote API revision 76 (`push:alerts`) and the phones' seal code are in place. **All of it is off** while the relay origin is empty, which it is in every build today: nothing is offered to phones and nothing is sent. Still to come: phone registration (iOS push entitlement, Notification Service Extension and Live Activity tokens; Android Firebase) and the live relay. The [mobile push plan](plans/mobile-push-relay-plan.md) tracks both.

## How it works

1. **One phone opts in.** It adds `push:alerts`, makes a 32-byte preview key, and registers its APNs or FCM token, that key and its alert choices with `PUT /device/push`. Revoking the phone deletes the registration in the same saved change. A Live Activity token needs an active iOS registration.
2. **The words are sealed.** The computer seals the preview JSON (2,048 bytes at most) with AES-256-GCM, a fresh 12-byte nonce, and the associated data `aiden-push-v1|<kind>|<pairingTag>`. The pairing tag is the first 8 bytes of `SHA-256(key)` in lowercase hex.
3. **The relay fills in fixed copy.** It gets `{token, kind, thread, pairing, sealed}`, holds no storage, logs no payloads, and writes the visible alert from one template per kind: `approval`, `question`, `completed`, `failed`, `bot_needs_you`, `bot_handoff`, `scheduled_run`, `test`. The Worker is shared TypeScript in `services/push-relay/` on `main`.
4. **Live Activities carry status only.** Apple hands these updates straight to the activity, with no extension to open a seal, so they hold `{v, status, started_at?, updated_at?, final?}` and never a run, approval or question id.
5. **Best effort.** Requests go only to the fixed HTTPS origin, with `Authorization: Bearer <AIDEN_PUSH_RELAY_TOKEN>`, no redirects, a 5-second limit and no retries. When the relay answers `410`, the token is removed if it is still the saved one.

A phone hears about a Bot message even when that Bot's chat is in front on the computer: that skips the computer's own banner only. Quiet hours and the daily limit still apply to both.

In the Rust app, the desktop and `aiden serve` both send alerts, and only while Remote Access is on and its listeners run: not after a relaunch with it off, nor when it could not start. Turning it off or quitting closes the connection of a send in flight; a request the relay has already read still counts. A revoked phone gets nothing after a send that had already started. A run alerts by its chat's title, and never for a Bot's chat or a chat phones cannot see. On `aiden serve`, a finished routine goes through the Bot's delivery log and waits for its quiet hours and daily limit as on the desktop; what waited is sent when they end, or at the next start with Remote Access on. Bots there raise no "Needs you" cards, so only runs and routines alert.

## Settings

| Setting | Effect |
| --- | --- |
| `AIDEN_PUSH_RELAY_TOKEN` | The relay's shared secret. Without it nothing is sent or offered. |
| `AIDEN_PUSH=0` | Turns push off, whatever else is set. |

The origin is a constant, not a setting: `PUSH_RELAY_ORIGIN` in `rust/crates/aiden-remote-server/src/push/client.rs`, and `AIDEN_PUSH_RELAY_ORIGIN` in `main/services/push/push-relay-origin.ts` for the Electron app. Tests use a loopback relay.

## Before turning it on

The owner supplies an APNs `.p8` key, a Firebase service account and a `RELAY_AUTH_TOKEN`, deploys the Worker, sets the origin constant and the matching `AIDEN_PUSH_RELAY_TOKEN`, and ships phone registration.
