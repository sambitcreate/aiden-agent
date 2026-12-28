# Durable Bots in the CLI

The CLI can host the desktop durable Bot-session core in a dedicated CLI profile. Enable it explicitly with `aiden bots enable-durable` while the daemon is running, then stop and restart the daemon with the same `serve` options. Enabling starts no inference, routine, self-introduction, or interrupted task. A new durable conversation starts for each Bot; legacy history remains available in its original chat and journal.

## Portable boundary and ownership

`packages/cli/src/bot-durable.ts` supplies the shared session service with a profile directory, bundled native lease helper, current capability admission, provider credentials, tools, approvals, memory, and preset creation. Session state, request deduplication, paused recovery, unsafe-tool replay, deletion fencing, and persistence remain implemented by `main/services/bot-runtime/`. The CLI pins both newly included packages, `pi-durable` and `chord`, to 1.6.0, the desktop's line; the desktop legacy adapter is unchanged. Pi Durable 1.4 upgrades a Bot's SQLite database to its schema version 2 the first time it opens; a CLI built on Pi 1.3.0 or earlier then refuses to open that Bot. Pi Durable 1.5 also moves a conversation's stored state forward the first time it writes to it (its `pi.live` document to version 3), so a CLI built on Pi 1.4.0 cannot read a Bot conversation that 1.5 has written to. Pi Durable 1.6 writes its tool tasks at `pi.tool` version 4 and its generation tasks at `pi.generation` version 3, so a CLI built on Pi 1.5.2 or earlier blocks those tasks (`task_too_old`) in a Bot that 1.6 has run. None of these upgrades can be undone.

The daemon owns the CLI profile for its lifetime. A Bot's SQLite database and memory live under `<agentDir>/bots/<encodedBotId>/`; records, managed homes and grants remain in `<agentDir>/bot-service/`, and schedules remain in `<agentDir>/schedules.json`. Capability checkpoint anchors remain outside `bot-service`. Never point a CLI daemon at a desktop profile or let old and new daemon binaries write the same profile. Permanent lease guard files must not be deleted, renamed, or restored from backup.

The shared core has no Electron singleton wiring. The bundle build audits the transitive durable-host graph and rejects platform/Electron imports, except DataStore's existing lazy desktop default-root fallback. Every CLI DataStore consumer supplies its own root; the existing Electron stub fails loudly if the fallback is reached. Real bundle tests execute the durable runtime from outside the repository, exercising this boundary and the bundled native helper.

Each model request re-admits the Bot and resolves its current credentials before dispatch. Its signal follows revocation. Each tool effect rebuilds the exact granted tool under a fresh admission; offered tools do not retain released authority. All MCP calls require an explicit approval in this host. Bot-message approvals keep the host-owned delivery deadline and expiry provenance; public approval responses omit private run/input ownership. Approvals can be answered from a paired phone or `aiden bots approve <wait-id> allow|deny`. Granted connection and file tools replay as unsafe; `message_bot` uses the shared durable replay receipt. No catalog refresh, provider connection, or background memory review is introduced.

## Migration and recovery

The explicit switch first waits for any paired device's Bot-chat write that was already admitted (a turn's opening message, a rename) to finish, holding back new ones, then writes a `preparing` marker, which blocks new legacy Bot generations and refuses the held-back writes. A write still running after 30 seconds stops the switch before the marker, with nothing changed. The switch then cancels and drains any active legacy Bot turn. It writes a private backup at `<agentDir>/bot-migration-backups/<uuid>/` containing complete Bot chat records and original Pi journal bytes. A recovery manifest records the format and chat count. Only after those writes succeed does the marker become `enabled`. It does not clear or overwrite any chat, journal, managed home, grant, schedule, or provider credential.

Until the daemon restarts, legacy Bot inference stays blocked and the new Remote features stay unavailable. The next daemon opens paused durable storage and inspects unfinished work. Interrupted conversation work waits for an explicit Resume. The messaging courier then reattaches deliveries the person already authorized; it may start a pending message or reply when its destination is idle. Other existing workspace automation retains its ordinary scheduler behavior.

A failed backup leaves `preparing` in place and inference blocked. Correct the reported storage problem and run `aiden bots enable-durable` again; it makes a fresh backup, preserving the failed attempt for inspection. Repeating a completed switch returns the original backup. The backup contains private conversation content and must be protected like the profile. Recovery backups are retained independently of active Bot deletion; remove them explicitly when rollback is no longer needed.

For rollback, stop the daemon first, retain the whole profile, and move only `bot-durable-v1.json` to a separate recovery filename. Restarting the prior CLI path uses the untouched legacy chats. Durable SQLite conversations remain in place for later recovery; rollback does not merge them into legacy history, and a CLI on Pi 1.3.0 or earlier cannot open them once a Pi 1.4 daemon has. Restore damaged legacy conversation content from `legacy-chats.json` only while stopped and after retaining the damaged originals. Do not restore authority checkpoints, credentials, or lease guards from a conversation backup.

## Supported surface

| Capability | Desktop host | CLI after explicit switch |
| --- | --- | --- |
| Durable Send, Resume, Dismiss, Stop, hard delete | Supported | Shared core and existing Remote endpoints |
| Stable request deduplication and paused restart | Supported | Shared core |
| Bot messaging (phase A) | Supported | Shared tool, private ledger, courier and Remote switches; no desktop delivery funnel |
| Folder access requests (`request_access`, phase B) | Desktop host only | The CLI does not offer access cards or temporary run grants; its saved Custom grants still apply |
| Plan approval (`propose_plan`, `plan_step`, phase C) | Desktop and capability-gated paired phones | No plan tools, coverage or `bot:plans` capability |
| Allow list (`bot:allowed`, phase D) | Desktop and capability-gated paired phones | Unavailable |
| Bot memory tools, recall, person edits | Supported | Shared store and existing Remote endpoints |
| Routines | Supported | Shared routine service/executor; paused turns are skipped |
| Pause and unpause (the person's switch) | Supported | `aiden bots pause` and `unpause` through the shared core and its pause file: a running turn is stopped and waits for Resume or Dismiss after unpause. Paired devices see a paused Bot as unavailable, and an open session stream hears the change at once. Devices can't pause or unpause a CLI Bot (those routes need `bot:handoffs`) |
| Hand-offs, `sign_in`, Bot rules, Bot computers | Supported (Bot computers on Apple silicon only) | Unavailable; `bot:handoffs` is not advertised |
| Starter presets | Supported | Shared crash-safe starter and creation-key store |
| Connection approvals | Supported | Local CLI or paired Remote approval response |
| Codemode scripts over connection, file, shell and lookup tools | Supported | Shared core (Pi Durable codemode); each scripted MCP call asks for approval like a direct one, and a pending one survives Resume |
| Rarely used tools load on demand (`load_tools`) | Supported | Shared core; see [tool-loading.md](tool-loading.md) |
| Automatic memory review/compaction steering | Supported | Unavailable; no background review is started |
| Proactivity proposals and notification feed | Supported | Unavailable; feature withheld |
| Rich activity, staged attachments, connection setup | Supported | Unavailable; features withheld |
| Companion-image inspection and read-only subagent forks | Supported | Calling durable conversation supplies the immutable transcript and attachment snapshot |

Capability negotiation advertises only wired endpoints. Existing native clients use their established feature fallbacks. Messaging uses Remote revision 54 and the `bot:messaging` capability. A capable device receives `list.messaging.enabled` and `detail.botMessaging` with `receive` and `send`; identity patches accept either per-Bot switch and `PUT /bots/messaging` accepts `{enabled: boolean}`. Older devices retain the shared transcript fallback and receive no messaging settings fields. Pause support arrived with revision 37, which the CLI serves without `bot:handoffs`.

The Bot CLI additionally exposes `session`, `send`, `resume`, `dismiss`, `stop`, `delete`, `approvals`, and `approve`. Send takes a JSON file containing `text` and a stable `requestId`; Resume and Dismiss take a stable request ID as their third argument. Keep the same ID when retrying an uncertain result.

## Bot messaging

Messaging is profile-local and defaults on. The global switch reads `botMessaging` from `<agentDir>/aiden.json`; only `false` is stored. Per-Bot receive/send switches use the same false-only representation in the shared Bot store. Turning a switch off blocks new sends; accepted deliveries retain their original deadline. The CLI keeps its granted tool list and memory tools, and declares `message_bot` with a fixed description whenever messaging is on and the Bot may send; its `action: "list"` returns the current peers. Reply, routine, intro and hop-2 turns keep the declaration and have the call refused per turn under the shared ingress rules, and scripts cannot call the tool.

The ledger is `<agentDir>/bots/bot-messages.json`, written atomically with mode `0600`. Immutable deletion markers live in `bots/.bot-messages.json.pending-purges/`. The courier purges a deleted Bot before its managed home and Bot record are erased, starts after session initialization, and disposes before runtime shutdown. It never resumes or interrupts the person's work to deliver a message. Corrupt messaging bookkeeping disables messaging while leaving other Bot features available. A roster check reads only local authority, model grants, pause state and spending; it starts no session or model request and fails closed for an unreadable Bot.

Bot responses count toward the Bot that runs them in the profile-local `spending.json`. Monthly and routine limits use the shared spending rules and `aiden.json` spending settings. Spending reads and the messaging roster make no provider or catalog requests. This host has no desktop delivery funnel or proactive notification feed.

## Acceptance

The bundled parity suite exercises preservation, failed-backup recovery, duplicate requests, memory persistence, routine deduplication, process-death Resume/Dismiss, paused routine refusal, pausing and unpausing from the CLI (a running turn stopped and left for Resume, the pause surviving a restart, and an open session stream hearing it), revocation, Bot-to-Bot messaging over a local fake SSE provider (with capability-gated HTTPS list/detail responses, global and per-Bot switches, false-only persistence, public approval redaction), and spending attribution. Shared desktop runtime tests cover the same core. macOS and Linux bundle/runtime acceptance, native capability fallback, and physical pairing/background behavior are separate gates; passing local storage tests does not establish physical-device acceptance.

## Optional desktop management

Accepted scheduled inputs retain host-issued routine provenance verified against the CLI scheduler’s task/run store; a public send cannot claim that origin.

Open work’s protected store/tool and linked execution helpers are shared-core code, but the Electron host owns the current Open work management integration. The standalone CLI does not advertise `bot:open-work` or serve its optional routes. This does not add an interactive CLI or a second scheduler.

Routine-model configuration and its `bot:routine-models` management capability are also wired by the Electron host only. Shared scheduler claim hooks remain optional so the CLI keeps its current model defaults and existing durable routine flow. The standalone CLI does not offer the desktop’s protected routine grants or unconfirmed-cost acknowledgement controls.

Bot peers and their `bot:peers` capability are also Electron-host features. The CLI does not install the pair authority or delivery actor, expose pair/exchange management, or offer `message_peer`. Paired clients leave those controls unavailable for a CLI host.

## Rust app

This section is about the Rust server (`rust/apps/aiden-server`). Everything above describes the TypeScript CLI, and the Rust server differs from it here:

- **Routines need durable Bots.** Without them a routine run fails and says to run `aiden bots enable-durable`. Each run adds the routine's saved notes and matching open waits to its prompt, and has the per-run spending limit. A `[SILENT]` reply is recorded as `silent`.
- **When a routine runs.** One that fires while its Bot is running a turn waits for that turn. A fire that already ran is skipped, and so is one while the Bot is paused or waits for Resume. Editing a routine whose run still waits for the Bot keeps that run; pausing or removing the routine drops it. A routine that is paused, stopped or cancelled while it runs is recorded as skipped, failed or cancelled, never as done. Resume continues it as the same routine, with the same limit, and with the reads that are approved at each call: one you removed in the meantime is refused.
- **Turns nobody is watching.** Approvals are asked for only when the person sent the message. A turn started by a routine or another Bot runs a connection tool only if it is one of that routine's approved reads. Any other call that needs approval is refused at once instead of waiting. Such a turn can't write the Bot's memory or start subagents, and a turn from another Bot can't use recall.
- **Cleanup.** Removing a routine or a Bot clears its waits and notes. A Bot is stopped before its routines are removed, so it can't plan a new one in between.
- **Planning tools.** A Bot with Schedules is offered `routines`, `await_event`, `routine_notes`, `routine_no_update` and `wake_up` when durable Bots are on, with the same limits as on the desktop: it changes a routine directly only on a turn the person started and only while the conversation has read no outside content, and it can never approve its own reads. Looking at its routines does not count as outside content, so the Bot can list them and then create, enable or update one. A list that shows a suggestion the Bot wrote after it had read outside content, and that you have not accepted, does count, because the suggestion can repeat what the Bot read. So does one an older version saved, or Electron.
- **Messages while a Bot works.** They wait their turn, in order, and a repeated request joins the first. Resume sends the interrupted message's attachments again, and keeps the tool calls that had finished: they are not made twice, and the Bot is told which one was interrupted. If the conversation can't be saved, `bots send` and a routine's run end with that error instead of waiting. Cancelling a routine that already runs stops the Bot's turn, so its next message is not held up.
- **Access.** Limits, grants and the full-access notice are shared with the TypeScript CLI. What earlier Rust servers kept in files of their own is not brought over: answer the notice again, and save the access of a Bot that had limits there before it works again.
- **Access files.** `bots create`, `bots access` and `bots chat-access` read their file as strictly as the TypeScript CLI: an unknown key, a wrong type or a missing `accessMode` refuses the whole file, and nothing is saved. Unlike the TypeScript CLI, they also refuse unknown keys beside `access`, because earlier Rust servers had limits there.
- **Deleting.** `bots delete` also removes what earlier Rust servers kept of the Bot: its old conversation file, and `workspace` and `memory.md` in `bots/<id>`. Anything else in that folder stays. If a file can't be removed, the deletion is finished at the next start. A damaged `bot-grants.json` or `bot-meta.json` is reported and doesn't stop it.
- **Another account.** When a connection is signed in with another account, the Bots that use it stop at once and need their access saved again. The TypeScript CLI can go on for up to three seconds.
- **Old Bot chats.** Before the switch to durable Bots, a turn in a Bot's chat gets the Bot's instructions and the tools its access allows there.
- **Messages between Bots.** They use the shared ledger and are followed only while this server has the Bots. If another Aiden has the same profile open, the server changes none of its messages, takes no new ones, and tries again every two seconds until the Bots are free. One Bot that takes long doesn't hold back messages to the others. An earlier Rust server kept a list of its own in `bots/bot-messages.json`; it is set aside as `bot-messages.json.serve-old`.
- **A refused phone message.** When a Bot's model or access is not there, a paired phone gets a conflict with the reason, and the same request can be sent again once that is repaired.
- **A turn that fails.** The message, the tool calls that finished and any text the model wrote stay in the conversation, followed by a failed turn. A paired phone gets the message to retry with it, but not what the provider said; that is only in the answer of `bots send` and in the saved conversation. The model never reads a failed reply. The same request sent again takes the failed one's place, however many later messages failed too.
- **Hooks.** The global hooks and the ones set for that Bot run in the Bot's folder: PreToolUse, PostToolUse, Stop, SessionStart, SubagentStop, RoutineRun and RoutineFailed ([hooks.md](hooks.md)). A hook that asks shows an approval for the Bot; on a turn nobody is watching the call is blocked instead. A tool call a hook could match doesn't run while the Bot's folder can't be read. What hooks print for you goes to the server's log.
- **Routine suggestions and results.** A paired phone can accept or decline a routine the Bot suggests with `propose`, and reads what routines delivered in the notification feed.
