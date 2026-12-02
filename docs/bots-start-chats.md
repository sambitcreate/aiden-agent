# Bots that start chats in your workspaces

A Bot can start ordinary Aiden chats in the project workspaces you allow it,
or in a new Git worktree of one, hand each chat a task, and follow it. Ask
COS "have someone fix the footer bug on the website in a fresh worktree" and
COS starts a chat in that workspace, which works like any chat you started
yourself. The started chat is plain Aiden in that project: it doesn't know the
Bot's instructions or memory, so the Bot writes everything the chat needs into
its task.

Desktop only (macOS and Linux), wherever **Chats can start other chats** is
on in Settings → Approvals → Advanced (see
[chats that run other chats](chats-that-run-chats.md)). Phones and
`aiden serve` come later ([plan](plans/bots-start-chats-plan.md)).

## Choosing where a Bot may start chats

Each Bot starts with an empty list: it may start chats nowhere until you add a
workspace. Open the Bot's side panel → Advanced → Permissions → **Start chats
in workspaces**, choose **Add a workspace**, and set each row to:

- **Ask each time**: the Bot shows you a card before every start there, in
  every approval mode (Never ask and Auto included), with no Always on it.
  Only a turn you are part of can start chats there; a routine or wake-up is
  told to ask you instead. A start runs there only if its own card named
  that workspace, so switching a row to Ask each time mid-call refuses the
  start rather than letting it through unasked.
- **Always allow**: the Bot starts chats there without a card, and its
  routines and wake-ups may too.

Only project workspaces are offered (never a scratch chat's or a No workspace
chat's folder). Allowing a workspace also allows its managed worktrees, with
the same setting; worktrees aren't listed on their own. **Remove** takes
a workspace off at once (a change that can't be saved is refused and the list
stays as it was); chats already started keep running. The list lives
in `bot-chat-places.json` in Aiden's user data (mode 0600), apart from the
Bot's record, so a Bot can't change it with `update_bot`, and it goes when
the Bot is deleted.

## The tool

Bots see one tool, `workspace_chats`, while Chats can start other chats is on.
Its description is the same for every Bot; the list is read with `places`, so
changing it never changes a Bot's tool list.

- `places`: the workspaces this Bot may use, each with its managed worktrees
  and whether starting there asks first.
- `start {chats: [{place, title, task, worktree?, base_ref?, branch_name?,
  result_schema?}]}`: up to the started-chat limit per call. `place` is a
  workspace or worktree id from `places`; `worktree: "new"` makes a new
  worktree of it (stacked on its branch when `place` is a worktree).
- `send`, `wait`, `read`, `list`, `stop`: the started-chat actions, acting
  only on chats this Bot started. `send` is new work, so it follows the list
  like a start: it refuses a chat whose workspace was removed, and one in an
  Ask each time workspace on a turn nobody can answer (it needs no card while
  you are there). A Bot is also told when each ends (below).

A malformed entry refuses the whole call before anything starts. Otherwise
each chat succeeds or fails on its own, with a sentence the Bot can pass on:
a workspace not on its list, one that is gone, one set to Ask each time on a
turn nobody can answer, or more than **5** of its chats working at once
(running or waiting on you; a chat you took over doesn't count). A start is
never replayed after an interruption, and its chats are keyed by the call, so
a retried call finds the chats it already made.

## Approvals and trust

A started chat runs under the stricter of the workspace's own approval policy
and the Bot's approval mode, checked again on every turn. A Bot's words are
never the person's: every chat a Bot starts or writes to runs tainted, so
Auto's approval judge never lets a call through on the Bot's say-so, and the
Bot's own run treats what comes back from a chat as outside content.

A start that needs no card (only Always-allow workspaces) is decided like any
other Bot call, and the rules page can block `workspace_chats` like any tool;
a Block row wins over the card. A turn from
Telegram or an approved peer can't use the tool at all, and a turn answering
another Bot's message can follow chats but not start them.

## In the started chat

The chat's first message says which Bot started it and that it will read the
chat's last reply. On the desktop its header reads "Started by COS" (a button
that opens the Bot's chat), its sidebar row carries the started-chat glyph
with that line as its description, and each message the Bot sends there is
labelled "From COS". A deleted Bot reads "Started by a deleted Bot". The chat
records its lineage (`startedBy` with `kind: "bot"`, the Bot's id and its
conversation's chat id). Once you write in it, it is yours: the Bot's `send`
refuses.

The Bot's Start chats in workspaces dialog also lists **Chats it started**,
newest first, each with its state ("Working · bot/footer", "Needs your
approval", "Done", "Yours now"), **Open**, and **Stop** while it works. The
list refreshes while any of them works, and offers **Try again** if it can't
load.

## Hearing back

When a turn the Bot started in a chat ends (finished, stopped, failed or
interrupted), the Bot is told with a turn of its own in its conversation,
labelled like "“Fix the footer” finished". Endings within 10 seconds of each
other share one turn, which carries each chat's id, its submitted result if
it has a schema, and its last reply (up to 4,000 characters), fenced as data.
A run the Bot already got back from `wait`, or stopped itself, is not told
again. Waiting for an approval or an answer never ends a turn, so it never
reports.

That turn runs like a routine: nobody is on the other end, so it asks no
questions, saves no memory, isn't read as the person's words, and can't start
more chats (it can `send` to, `read` or `stop` them, under the same rules as
any unattended turn). It belongs to no routine: it gets no routine notepad,
the legacy "Routines go ahead without asking" switch never covers it, and its
per-routine-run spending limit doesn't apply to it: its cost counts toward the
Bot's monthly limit, and the six-an-hour cap below bounds how often it runs.
Its request id is
derived from the endings it reports, so telling the same endings twice starts
one turn. While the Bot is busy the turn waits for the running one. A Bot's
conversation gets at most six of these turns an hour, so a Bot that answers
each ending by sending more work can't loop on its own; endings past that
stay owed and are told together once the hour has room again. A Bot that
is paused, interrupted, out of budget or without a model keeps the ending
owed; it goes with the Bot's next ending, or at Aiden's next start.

## Stop, Pause and Delete

The person's **Stop** on the Bot (on the Mac, a phone or Telegram) and
**Pause** stop the chats it started too, except ones the person took over, and
their endings aren't reported to it; once the Bot starts or sends to a chat
again, endings reach it again. A Bot's own stop of a stalled run leaves its
chats running. Deleting a Bot stops its chats; the chats stay in their
workspaces, read "Started by a deleted Bot", keep the approval they started
with (their links survive the Bot's conversation being erased), and nothing
leads them any more.
