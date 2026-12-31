# Bots that message each other

Ask a Bot to get help from another Bot. It writes its own message and finishes its current turn. The other Bot answers in its own chat, then the first Bot receives the answer as a new turn and brings the result back to you.

A message shows who asked or replied. The message and final answer cross between the two Bots; their chat histories, working steps, files, permissions and personal memory stay separate. The receiving Bot uses its own model and access. Another Bot's words never count as your approval.

## Controls

Messaging starts on. You can change it on desktop, iOS and Android:

- **Bot messaging** in **Settings → Bots** controls the profile. On a phone, use **Bots can message each other** on the Bots page; it is the same setting.
- On the desktop, a Bot's **Settings → Permissions** has one **Can message other Bots** switch. It is on only when the Bot may both send and receive; turning it on allows both, turning it off stops both. The stored settings are still the two directions, so a phone's **Other Bots can message {name}** and **{name} can message other Bots** switches keep working, and a Bot with only one direction on shows the desktop switch off until someone turns it on. Nothing changes until someone flips a switch.
- **Approved Bot pairs** under the same group opens the Bot's [approved pairs](bot-peers.md).
- Turning messaging off for all Bots disables the per-Bot controls. Older paired hosts without messaging support show no messaging controls.

A switch prevents new sends. An already accepted exchange keeps its original deadline. Deleting a Bot removes its private message work and prevents it from being recreated by recovery.

## Replies and approvals

The recipient can ask the person to approve a step in its own chat. The sender shows a waiting line, such as "COS is waiting for you to approve: Create 3 events". Answer the actual approval card in the recipient's chat on desktop or a paired phone. There are no approval buttons on the sender's waiting line.

The recipient still follows its rules. An uncovered Ask first rule still asks; a Hand off to me rule blocks the Bot-started step. A [plan approved by the person](bot-rules.md#approve-a-plan-once) can cover eligible steps within this exchange's deadline. The routines setting that goes ahead without asking does not apply to these turns. Bot-message turns cannot answer cards, change settings, save or recall personal memory, create routines or wake-ups, start subagents, or open question, hand-off, sign-in or browser flows.

Only a final answer is forwarded. Silence, failure and an unanswered deadline produce a status row instead of another model turn. If the sender is paused, interrupted, over budget or unable to use its model, the saved answer stays visible without resuming it. A failed or stopped reply turn also keeps the answer as a display row.

The normal final result and status notifications follow the Bot's configured delivery channels. Phone polls retain their cursor and delivered-ID progress if the pairing changes or any original notification projection grant is lost before posting completes. A nested child's answer is relayed into its sender's chat, or shown there as saved text; its answer is never delivered separately through the delivery funnel. Text-free child status notifications can still say that it is waiting or could not finish.

## Nesting and limits

A Bot you ask can message another Bot. That recipient can ask one more Bot, then the answer travels back through the same chain. The final recipient and reply turns cannot send more messages, and no Bot can message one already in the chain. Routine and self-introduction turns cannot start an exchange.

Each accepted exchange has a **30-minute window**, including approval waits. A nested request shares the earlier ancestor deadline. Busy Bots finish their current work first. Messaging never resumes, stops or dismisses a person's work, or removes their queued messages.

Limits apply to accepted sends:

| Limit                                 | Amount                                |
| ------------------------------------- | ------------------------------------- |
| Message                               | 4,000 characters                      |
| Forwarded answer                      | 8,000 characters                      |
| Unfinished exchanges per sender       | 3                                     |
| Sends per sender in five minutes      | 20, followed by a ten-minute cooldown |
| Sends per pair of Bots in a local day | 30, counting both directions          |

Refused attempts do not spend a quota slot; an accepted exchange that later fails still counts. A recipient that is paused, has no model or is over budget is refused before a new delivery is accepted.

## Messages from an ordinary chat

The `aiden_bots` tool lets a workspace chat message a Bot. The Bot treats that turn as one nobody on its side is watching: it cannot change its own rules, memory, routines or access, cannot show the person approval cards of its own, cannot pass the message on to another Bot, and its Auto mode never counts the request as the person's own. A chat with No Access cannot message or pause a Bot. A change to a Bot (creating one, or giving it an MCP server) always goes through an App Proposal card.

## CLI host

The serve-only CLI daemon supports the same tool, bounded exchange, controls and durable recovery for its Bots. Paired phones use the same capability-gated Remote contract. The CLI records paid Bot response costs in its profile-local spending ledger and enforces configured monthly and routine-run limits. It does not wait out provider usage limits or offer a spending settings editor. The CLI has no terminal chat interface. See [durable CLI Bots](cli-durable-bots.md).

## Storage and recovery invariants

- **Ledger:** `<profile>/bots/bot-messages.json` (atomic writes, mode `0600`), protected by one profile-wide serial lock never held across session, approval, or delivery-funnel calls. Retains up to 500 full display rows without evicting open work or unacknowledged effects; quota bookkeeping and hashed replay receipts (carrying the host durable tool task ID, never message text) live independently of display pruning.
- **Courier & input provenance:** `message_bot` records a delivery and returns immediately; an external courier submits only via atomic idle-only send and observes busy targets via cancelable `awaitReply`. Incoming turns use host-owned `aiden.bot-message-input` entries (request IDs `bot:<sender>:<hop>:<uuid>` / `botreply:<uuid>`), which memory review, compaction flush, and recall treat as unattended independently of display notices.
- **Fail-closed deletion markers:** Deleting a Bot records an immutable mode-`0600` marker (`<sha256-of-bot-id>.<uuid>.json`) inside mode-`0700` `<profile>/bots/.bot-messages.json.pending-purges/` before reading the main ledger, so a corrupt ledger never blocks Bot deletion and damaged markers fail closed without overwriting evidence.

## Approved Bot pairs

[Bot peers](bot-peers.md) provides a separate named-pair delegation contract through `message_peer`. Its exchange, spending and recipient-rule authority remains separate from `message_bot` messaging.
