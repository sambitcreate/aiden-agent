# Bots that start chats in your workspaces

Status: In progress (2026-11-29). The owner approved the plan with the
recommended answers to all three decisions. PR 1 (the hidden core) is built on
`feature/bots-start-threads-aiden-6766a5` and PR 2 (the tool) on
`feature/bots-start-chats-2-tool` and PR 3 (hearing back) on
`feature/bots-start-chats-3-hearing-back` and PR 4 (desktop UI) on
`feature/bots-start-chats-4-desktop-ui`, stacked; PR 5 is later.

## Why

Asked "can you start a new thread in Aiden?", a Bot (COS) answered no, and it
was right. Every way into a Bot (you, a routine, a wake-up, `message_bot`,
`message_peer`, Telegram) is a message into the Bot's one conversation, and
every tool it has acts there. So when its morning roundup finds that
`sparkbar`'s review job has failed three times, it can only tell you. It
can't open a chat in the `sparkbar` workspace, in a fresh worktree, with the
failing run as the task.

The goal: a Bot can start an ordinary Aiden chat in a workspace you allow, or
in a new worktree of it, hand it a task, and hear back when it ends.

## What exists today

- **Workspace chats already do this.** `child_chats`
  ([guide](../chats-that-run-chats.md), Proactive Aiden phase 5) lets a chat
  start, send to, wait on, read and stop other chats, in its own workspace or
  a new managed worktree, with structured results. The core is
  `main/services/chat-orchestration/` (`child-chats.ts`, `links.ts`,
  `completion-delivery.ts`, `result-schema.ts`).
- **Main can already create and run a chat with no window.** `ChildChats` and
  the MCP `aiden_chat_start` both call the in-process
  `AidenRemoteChatService` (`create`, `moveToNewWorktree`, `startTurn`), all
  idempotent by key. A worktree is its own `Workspace` record; a chat has no
  cwd or branch of its own, only `workspaceId`.
- **Bots are not offered it, for three structural reasons.**
  1. A Bot's tools come from `createBotToolSources().candidates()`
     (`bot-runtime/bot-tool-sources-main.ts`) on the durable Bot runtime, not
     from `llm-client`, where `child_chats` is offered (`offersChildChats`).
  2. `ChildChats` takes the lead's workspace as the only place to start chats
     (`lead()` in `child-chats-main.ts`). A Bot's workspace is its private
     managed home, not a project.
  3. A started chat's ending reaches its lead as a notice in a chat
     (`NoticeDelivery`). A Bot takes input only through `sessions.send`.
- **The safety model is already built** and should be reused whole: `start` is
  Consequential, a started chat never does more than its lead allowed (the
  approval ceiling), outside content travels with the lead's words (taint),
  replies come back fenced as data, depth is one, starts are keyed so a replay
  never starts twice, and writing in a started chat makes it yours.

## Approaches

**A. Let a Bot be a lead of ordinary chats (recommended).** Generalize the
`child_chats` core from "lead is a chat" to "lead is a chat or a Bot", add a
target workspace, and give Bots a thin tool over it. The started chat is a
normal Aiden chat in the sidebar under that workspace, marked "Started by COS".
Reuses the ceiling, taint, idempotency, worktree coordinator, links file and
desktop lineage UI. Cost: the completion path and the lead resolver need a Bot
branch, and Bot approvals need one new consent kind.

**B. Give Bots several conversations, one per workspace.** The Bot itself, with
its persona and memory, would work in the project. This breaks the "one durable
conversation per Bot" rule the runtime, phones, Telegram, memory review and the
one-way Pi 1.6 migration all rest on (`bot-application-service.ts` deletes
extra Bot chats today). Much larger, and it would put a Bot's standing
permissions inside a code checkout. Not now.

**C. Hand Bots the outside-app tool (`aiden_chat_start`).** Smallest change, but
that path has no ceiling from the starter, no taint link, no completion
delivery and its own per-app limits. It would be a second, weaker copy of A.

A is the pick: it is the only one where the safety rules come for free.

## Design

### The tool

One Bot tool, working name `chats` (final name is the builder's call; it must
not be `child_chats`, whose description assumes a workspace lead). Actions:

| Action                                 | What it does                                                                                                                                   |
| -------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `places`                               | Lists the workspaces this Bot may start chats in: id, name, folder, whether it is a git repository, and whether starts there are pre-approved. |
| `start`                                | Starts chats, each `{place, title, task, worktree?: "none" \| "new", base_ref?, branch_name?, result_schema?}`.                                |
| `send`, `wait`, `read`, `list`, `stop` | As in `child_chats`, limited to chats this Bot started.                                                                                        |

`start` returns each chat's id, workspace and branch. A Bot may not start a
chat in its own home, in a scratch or no-workspace chat, or in another Bot.

### Who the started chat is

An ordinary Aiden chat, not the Bot. It uses the workspace's own model
resolution, skills, MCP servers and rules. The Bot's persona, memory and
connectors do not travel; what the Bot knows goes in `task`. The first message
is the task after a line naming the Bot, as `child_chats` does for a lead chat.

### Where a Bot may start chats

- New per-Bot setting in Profile → Advanced → Permissions, next to messaging:
  **Start chats in workspaces**, with a list of chosen workspaces. Each row has
  **Ask each time** (default) or **Always allow**. Stored on the Bot record;
  a removed workspace drops from the list.
- The global **Chats can start other chats** switch (Settings → Approvals →
  Advanced) turns this off for Bots too.
- **Existing worktrees count.** A managed worktree is its own workspace
  record, so allowing a repository also allows its managed worktrees, with the
  repository's Ask or Always setting. `places` lists each one under its
  repository with its branch, so a Bot can start a chat in a specific existing
  worktree (`place` is that worktree, `worktree: "none"`), in the repository's
  main checkout, or in a new worktree.
- `places` returns only that list. A `start` naming anything else is refused
  with a fixed sentence that tells the Bot to ask you to add it.
- Mac and Linux desktop only, behind the existing host capability
  `childChats`. Not on `aiden serve` until `child_chats` is (D9).

### Approvals and limits

- **`start` is Consequential.** On a turn you are in, an **Ask each time**
  workspace shows the Bot approval card (desktop, Inbox Needs you, phones)
  naming the workspace, the worktree choice, the title and the task. The card
  offers Once, Always for this workspace, and Not now, through the existing Bot
  allow list (`bot-allow-list.ts`) with a new target kind, so Remove takes it
  back.
- **Routine, wake-up and event turns** can `start` only in **Always allow**
  workspaces. Anywhere else the call is refused at once ("nobody is here"),
  matching how those turns already treat questions and hand-offs. Telegram,
  `message_bot` and peer turns never get `start`.
- **Ceiling.** The link stores the stricter of the target workspace's approval
  policy and the Bot's own, and each turn narrows it by both as they stand
  then. A Bot in Ask mode cannot get Never-ask work done by starting a chat in
  a Never-ask workspace.
- **Taint.** If the Bot's run holds outside content (mail, a web page, a
  connector, a peer) when it starts or sends, the link is marked and the chat's
  runs start tainted, exactly as for a tainted lead chat. Replies the tool
  returns from a tainted chat mark the Bot's run outside.
- **Depth.** A chat a Bot started never gets `child_chats`, as today
  (`startedBy` is set).
- **Budget.** Starts count against the Bot's daily proactive limit on routine
  turns, and a new cap of 5 Bot-started chats running at once per Bot.
  (Workspace leads have no cap; a Bot acting unattended should.)
- **Pause.** Pausing a Bot stops the running turns of chats it started, except
  ones you wrote in, and holds their endings until Resume. Stop in the Bot does
  the same, as Stop in a lead does.

### Hearing back

When a turn the Bot started ends, `ChildChatCompletions` groups endings for 10
seconds as today, then delivers one message into the Bot's conversation with
`sessions.send(botId, { requestId: "chatdone:<group>" })`: each chat's title,
state, and last reply or submitted result fenced as data (4,000 characters).
That ingress is unattended and may `read`, `send`, `wait`, `list` and `stop`,
but not `start`, so endings cannot chain into new chats. It respects the Bot's
pause (quiet hours don't apply, since the turn notifies nobody by itself), and
a conversation gets at most six ending turns an hour; a held ending stays owed
and is told when the hour has room. An ending `wait` already returned is not delivered again.

### Lineage and UI

- `ChatMeta.startedBy` gains `kind: "bot"` with `botId` (no migration; pre-1.0).
- The link gains the Bot as lead. Links stay in `chat-orchestration.json`.
- Desktop: the started chat's header reads "Started by COS" and opens the Bot;
  its sidebar row carries the Bot's avatar glyph; messages the Bot sent read
  "From COS". The Bot's chat shows a tool row per start with **Open**. Profile
  gets a **Chats it started** list (title, workspace, branch, state, Open,
  Stop), fed by the existing started-chats views.
- Phones: started chats already appear as ordinary chats. The Bot's tool row is
  a plain line. "Started by" labels on phones wait on D8 of the proactive plan.

## Build order

Stacked PRs, each with its docs.

1. **Core: a Bot can be a lead (hidden). Built.** As built: the lead is the
   Bot's own conversation (its chat id), so the `chat:<lead>` audience, the
   link store and `childrenOf` work unchanged; `startedBy` kind `bot` carries
   both `botId` and that `chatId`, and the Remote create records it via
   `botOfChat`; links carry `leadBotId`, which can't change or be dropped,
   and a damaged one drops the link. `ChildChats` takes a `place` port;
   `chat-orchestration/bot-lead.ts` holds `botLeadCeiling` (the Bot's mode,
   no grant narrowing) and `botStartPlace` (project folders only, the
   per-Bot allow port, ceiling narrowed by the workspace's policy). The main
   wiring's allow port refuses every workspace until PR 2. A Bot-led ending
   stays owed and is never posted as a chat notice until PR 3. Original scope: `startedBy` kind `bot`; link lead
   reference (chat or Bot); `ChildChats.start` takes a target workspace from
   its `lead()` port instead of assuming the lead's own; ceiling from two
   policies; audience for Bot leads. Tests in `test:chat-orchestration` and
   `test:approval-gate`: ceiling narrows by both sides, lost link falls back to
   Ask, a `bot`-lineage record round-trips and a damaged one is dropped.
   Size M.
2. **The Bot tool, setting and approvals. Built.** As built: one fixed
   `workspace_chats` tool (`main/services/bot-workspace-chats/`) with
   `places`, `start` and the started-chat follow-up actions, offered while
   Chats can start other chats is on; the per-Bot list lives in
   `bot-chat-places.json` (not the Bot record), edited only from Profile →
   Permissions → Start chats in workspaces, each row Ask each time or Always
   allow, a repository's row covering its managed worktrees. The card is the
   Bot's ordinary live approval (`approvalFor`), shown on attended turns for
   Ask workspaces; the tool itself refuses Ask workspaces on unattended turns
   and caps working chats at 5. No new allow-list target kind was needed:
   the rules page treats `workspace_chats` like any tool. Original scope: Tool, candidate
   (`replay: "unsafe"`, keyed by `callId`), `botToolVerdict` and ingress rules,
   per-Bot setting and its Settings UI, allow-list target kind, approval card
   copy, `places`, same workspace and new worktree, taint in both directions.
   Tests: refusals per ingress, an unlisted workspace, replay finds the same
   chats, card Once/Always/Not now, Remove revokes. New
   `docs/bots-start-chats.md`; README, PRODUCT, `docs/chats-that-run-chats.md`.
   Size L. Screenshots.
3. **Hearing back, Pause and Stop. Built.** As built: `ChildChatCompletions`
   takes a `toBot` port that sends one unattended turn per group under a
   `routine:chatdone:<hash of the endings>` request id (so the routine
   restrictions apply and a resend dedupes), labelled with the notice title;
   a held ending goes with the Bot's next one or at the next start. The
   person's Stop (via the `stopping` turn intent, so a stall stop doesn't
   count) and Pause stop the Bot's chats and quiet their endings until the
   Bot starts or sends again; deleting a Bot stops its chats and keeps
   their links (so their ceiling holds instead of the lost-link Ask).
   Ending turns are excluded from routine notes, routine task ids and the
   legacy routine go-ahead.
   An ending turn can't start chats, and a Bot conversation gets at most six
   ending turns an hour, so sending more work after each ending can't loop
   unattended. Quiet hours don't apply: the turn
   notifies nobody by itself. Original scope: Completion delivery into the Bot,
   grouping, `wait` dedupe, quiet hours, pause hold, recovery of owed endings
   at startup, the running-chats cap. Tests in `test:chat-orchestration` and
   `test:bot-proactive`. Size M.
4. **Desktop UI and onboarding. Built.** As built: `startedByLabel` /
   `fromLeadLabel` in `renderer/lib/chat-lineage.ts` name a Bot lead from
   the Bot list in the chat header (opens the Bot's chat), the sidebar row
   and lead messages; the Profile dialog lists Chats it started
   (`bots:startedChats`, `bots:stopStartedChat`) with Open and Stop; the
   "Meet your Bots" gallery copy mentions it (no new tile or art). The
   Playwright spec was not written: the flow needs a fake provider driving a
   Bot tool call, and the behaviour is covered by the unit suites. iOS and
   Android don't read `startedBy`, so they are unaffected. Original scope: Lineage header, sidebar glyph, "From COS",
   tool row, Profile list, the feature-gallery tile's copy and art test.
   Playwright spec with a fake provider in a Cua Space: Bot starts a chat in a
   new worktree, approval card, chat ends, Bot is told, Pause stops it. Check
   the iOS and Android Bot transcript and chat-list consumers render the new
   lineage kind without failing. Size L. Screenshots.
5. **Later.** Phone labels and a phone Profile list (one Remote revision,
   claimed at merge), `aiden serve` after D9.

## Decisions for the owner

All answered 2026-11-29 with the recommended option.

1. **May unattended turns start chats?** Yes, only in workspaces set to Always
   allow. This is what makes the morning-roundup case work.
2. **Default for the per-Bot setting.** Off, with an empty list, and the Bot
   told (in the refusal text) how to ask you to add a workspace.
3. **Who answers in the started chat.** Answered 2026-11-29: ordinary Aiden.
   The owner wants a tool that starts chats in workspaces and worktrees, not
   the Bot itself working in the project (approach B).

## Risks

- **A new way for outside content to reach a code checkout.** A Bot that reads
  mail could be talked into starting a chat with a hostile task. Mitigations
  are the workspace list, the card, the two-sided ceiling and taint; decision 1
  is the lever if that is not enough.
- **Two orchestration leads in one core.** The lead abstraction must stay
  small; PR 1 is hidden so it can be reviewed alone.
- **Worktree litter.** Unattended starts with `worktree: "new"` can pile up
  checkouts. The Storage Review flow already lists them; the running-chats cap
  and the free-space refusal bound the rate.
