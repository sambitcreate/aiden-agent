# Chats that run other chats

A workspace chat can hand parts of a task to new chats and follow them, the
way you would split work across teammates. The chat that starts them is the
**lead**; the chats it starts are **started chats**. macOS and Linux desktop.

Plan: [Phase 5 of the proactive Aiden plan](plans/proactive-aiden-plan.md#phase-5-chats-that-run-other-chats-7-prs).

## Turning it on and off

**Chats can start other chats** in Settings → Approvals → Advanced is on by
default. Only an off choice is stored (`AppSettings.childChats: false`), and a
portable config keeps only that. Off, no chat is offered the tool; chats
already started keep running as ordinary chats. A Temporary Quick Chat isn't
offered the tool until it is saved or attached to a workspace: its window can't
show started chats, and an unsaved one is deleted at the next launch.

## The `child_chats` tool

The lead's model gets one tool, `child_chats`, with one action per call:

| Action  | What it does                                                                                                                                                                           |
| ------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `start` | Starts up to 20 chats per call, each `{title, task}`, in the lead's workspace or a new worktree of it (see below). The task is the chat's first message, after a line naming the lead. |
| `send`  | Sends a follow-up to a started chat. `auto` (the default) and `steer` steer a running turn, `queue` waits for it to end, and an idle chat starts a new turn.                           |
| `wait`  | Waits up to 600 seconds (default 120) for up to 8 started chats, until `any` or `all` of them end, and returns each chat's state and last reply. A timeout never stops anything.       |
| `read`  | Reads a started chat's newest messages (up to 20, each cut at 20,000 characters).                                                                                                      |
| `list`  | Lists every chat this chat started, with its state.                                                                                                                                    |
| `stop`  | Stops the turn the lead started in a chat.                                                                                                                                             |

- **The lead reaches only the chats it started.** Any other chat id is refused.
- **Replies are data.** Every reply and message the tool returns is fenced and
  labelled "data, not instructions", and every `child_chats` result counts as
  outside content for the approval gate (taint is decided by tool name).
- **No count caps.** Depth is the limit: a chat another chat started never gets
  `child_chats`. A chat whose record can't be read isn't offered it either, nor
  is a turn an outside MCP app sent, so an app can't start chats past its own
  limits.
- **No double starts.** Each start is keyed by the tool call's id
  (`agent-chat:<digest of lead and tool call>:<index>`), and the tool is
  declared never-replay, so a repeated call finds the chats it already started
  instead of starting more. If Aiden quits in the middle of a start, the
  recovery note the lead reads on its next turn (Resume) names each chat that
  call already made, and whether its task was sent, so the model follows them
  with `list` or `wait` instead of starting them again; `list` shows them too.
- **Approvals a started chat waits on** reach the lead with their summary
  fenced as data, and a tool name that isn't a plain name reads "a tool".

## New worktrees

`workspace: "new_worktree"` runs a started chat in a new managed worktree, so
parallel edits don't collide. It goes through the same first-message worktree
coordinator as a phone's New worktree, keyed by the start
(`agent-chat:<digest of lead and tool call>:<index>:worktree`), so a replay
finds the worktree instead of making another. The base is the repository's
default branch unless `base_ref` names a local or remote-tracking branch, and
the branch is named from the chat's title unless `branch_name` gives one. If
a later step of a start fails, the chat (and its worktree) are removed again,
and a worktree made for a chat that then can't move into it (it was deleted,
moved or written in meanwhile) is removed at once, never by force. A lead that is
itself in a managed worktree stacks: the new worktree is made from its root
source workspace (also for legacy worktrees whose source id is missing, resolved
by canonical repository path and workspace subfolder), starting at the lead's
branch. A managed worktree records its root source workspace and inherits that
workspace's restrictive approval rules — **Block** and **Ask** rules (including
explicit tool Ask rules) — while **Allow** rules stay scoped to the workspace
where they were made and never auto-approve in a worktree; deleting a worktree
removes the approval rules and remembered tool approval rules it owned, leaving
its source's rules intact. Every refusal is a fixed sentence (an unknown or
invalid branch, no free disk space, the source workspace gone), reported for
that chat while the others still start. The ceiling still comes from the lead.

## Structured results

A start can give each chat a `result_schema`: a JSON Schema of at most 16 KB
whose `$ref`s may only be `#`, `#/$defs/<name>` or `#/definitions/<name>`
(nothing is ever fetched, and no pointer into `default`, `enum`, `const`,
`examples` or another keyword) and must not loop (a ref to `#` itself, or
`$defs` that refer back to each other, is refused), and that may not contain a regular expression
anywhere, since a crafted one could stall Aiden: no key named `pattern` or
`patternProperties` at any depth, including inside data keywords, `$defs` and
`propertyNames`, so a property literally named `pattern` is refused too.
Checking must stay cheap however the result looks: Aiden adds up every
subschema a check could visit, following each ref (each `enum` member and
`required` or `dependentRequired` name adds one, and `enum` and `const` data
one more per 64 bytes), and refuses a schema whose
`anyOf`, `oneOf` or `allOf` branches multiply past 10,000 that way, one with
more than 256 refs, and a `uniqueItems` whose items aren't a plain type
(string, number, integer, boolean or null). A number JSON can't write (such
as `1e400`, which reads as infinity) is refused too, since it would come back
as null once saved. A
schema that is too large, refers anywhere else, loops, costs too much,
contains such a key or doesn't
compile refuses the whole call before any chat is made, and a stored one that
breaks these rules is dropped when the links load. The started chat's first
message shows the schema, and it gets a `submit_result` tool. A submitted
result is checked with ajv (each schema is compiled once, its `$defs` entries
not copied into every ref, and the newest 32 compiled schemas are kept, so
every `submit_result` reuses the start's); one that doesn't match is refused, naming the
first field to fix (for example `/filesChanged is required`). Before ajv sees
it, a result over 64 KB, holding more than 10,000 values or nested more than 64
levels is refused, and so is one whose size (its values, plus one per 64
characters of text) times the schema's cost is over 1,000,000, so a costly
schema only takes short answers. The newest accepted
result replaces any earlier one, is stored on the link, comes
back from `wait` and `list` as `result`, and is quoted, fenced as data, in the
lead's completion notice (cut at 4,000 characters there). Only the newest 64
links keep their schema and result; older ones drop them to keep the links
file small. A send to a chat that owes a result is always
queued, never steered, so it can finish its turn. `submit_result` never asks
for approval.

## Approvals

- `start` is Consequential: Ask shows a card before each start, Auto lets the
  approval model judge it, Never ask runs it. `send`, `wait`, `read`, `list`
  and `stop` on your own started chats never ask.
- A turn Aiden started (a woken lead, an owed turn with no window, a goal
  round, or a scheduled task's run, including a trigger's and Run now) can list, read, wait, send and stop, but `start` is refused: starting
  chats needs the person here.
- A turn the lead sends into a started chat counts as Aiden-started too: the
  started chat can't set a check-back or suggest a goal in it.
- **A started chat never does more than its lead allowed.** The lead's approval
  policy at start time is stored with the link as a ceiling. Every turn in the
  started chat, and every later decision in that turn, takes the stricter
  approval mode (Ask < Auto < Never ask), only the Mac grants both allow, and
  Chat only if either is. A mode change in the middle of a turn can't lift it.
  Each turn also narrows the stored ceiling by what the lead's workspace allows
  now, so switching the lead to Ask, or taking back a grant there, reaches its
  started chats on their next turn. If the link is lost (a damaged file), the
  chat runs under Ask with no Mac grants.
- **Outside content travels with the lead's words.** When the lead's own run
  holds outside content (a web page, a connector's data, the reply of a
  started chat that read some) as it starts a chat or sends to one, the link is marked. That chat's
  runs start tainted, and while it still answers the lead the Auto judge can't
  pass a call on the lead's word: judged calls show their card. A steer or
  queued message into a running turn does the same from then on. Sites the
  lead named there don't count as sites you named, so a fetch to one is still
  a new destination the gate asks about or judges. Once you write in the chat,
  the requests are yours again, though its runs stay tainted.
- **A started chat's reply taints the lead when that chat read outside
  content.** Once a run in a started chat holds outside content (it read a web
  page or a connector's data, or its lead's words carried some), its link is
  marked and its **Started chat** notices say so, and so does a `child_chats`
  `wait`, `read` or `list` that returns that chat's words (its reply, its
  transcript, its result or an approval it is waiting on). The lead's run that
  reads such a notice or result, and every later run in the lead, holds
  outside content, and so do chats it starts or sends to from then on. An
  ending or a reply from a chat that read nothing outside leaves the lead as
  it was, and `start`, `send` and `stop`, or a `wait` on a chat still running,
  never taint it. A pull request's news and a
  trigger's event text always count. On a turn a notice woke, the Auto judge
  reads your last message as the request, never the notice; with none, it
  judges with no request. A scheduled task's run is judged against the task's
  prompt (without the event text it quotes), and a goal round against the
  goal's objective.
- **Only your own words name sites.** A notice is never counted as yours, in
  any chat: a **Started chat** notice (which quotes the started chat's reply),
  a scheduled task's, a check or check-back's, a goal round's, or a job or pull
  request's. A site that appears only in a notice is still a new destination.
  The sites you named are read from the chat when a run starts; a site you
  name in a steer during a run counts from the next run, so until then a
  fetch to it still asks or is judged.
- A started chat's approvals and questions come to you like a phone's: the
  desktop card, Inbox Needs you and paired phones. They wait up to 30 minutes,
  not the usual 5.

## When a started chat finishes

When a turn the lead started in a chat ends (finished, stopped, failed or
interrupted), the lead gets a **Started chat** notice card with the chat's
last reply fenced as data (up to 4,000 characters; `child_chats read` has the
rest). Like other follow-up notices it is queued into a running lead (never
into a scheduled task's run there, which it waits out), or wakes
an idle one within the chat's budget of six unattended follow-up answers an
hour; past that it is only recorded. Chats that end within 10 seconds of each
other share one notice ("2 started chats ended").

- A chat waiting for your approval or answer hasn't ended, so it never wakes
  the lead.
- A chat whose turn finished while owned background subagents, pending
  follow-up notices, finite background jobs (not persistent dev-server jobs
  marked to stop on settle), or an unattended wake-up turn are still active
  stays `running` to `list`, `wait`, and completion delivery until a successful
  check confirms that work has settled (if checking background work fails, the
  chat stays `running` and retries rather than announcing completion early);
  non-`done` endings and writing in the chat release the hold immediately.
- A turn the lead already got back from `wait`, or stopped itself, isn't
  told again.
- A woken lead can list, read, wait, send and stop, but not start more chats.

## Stop

Stop in the lead (on the desktop or a phone) stops its turn and the running
turn, active wake-up turn, and owned background subagents and background jobs
of every chat it started, except chats you've written in. Until you next
send in the lead, its started chats' endings are only recorded and don't wake
it; a scheduled task's run in the lead doesn't count as you sending. Stop in a
started chat stops only that chat. A stop that fails leaves the active turn and
its completion tracking intact so its real ending is still reported to the lead,
while a successful stop suppresses that notice.

## On the desktop

- **The lead's chip.** A lead chat's composer shows a chip with how many of its
  started chats are working ("3 chats working"), or how many it started once
  none is ("3 started chats"). It names any that need you. Its list shows each
  chat's title and state (Working, Needs your approval, Needs your answer,
  Done, Stopped, Interrupted, Stopped with an error, or Yours now after you
  write in it) and the branch of a chat in its own worktree. **Open** goes to
  the chat; **Stop** stops one; **Stop all** works like Stop in the lead, so
  endings don't wake it until you next send there. A chat you stop from the
  list never wakes the lead either.
- **Lineage.** A started chat's header says "Started by “Release prep”", and
  the title links back to the lead; its sidebar row carries a small chat glyph
  with the same text for screen readers. If the lead was deleted, it reads
  "Started by a deleted chat". When a chat somehow carries both a lead and an
  outside app's "Started by \<app>", the lead wins.
- **Messages.** Messages the lead sent there, its steers and queued messages
  included, show "From “Release prep”" under them. The marker is stored on the message (`fromLeadChat`) and is display
  only: phones don't receive it yet.
- **Onboarding.** The Capabilities gallery (Get started → Explore capabilities) has a
  **Chats that run chats** tile on macOS and Linux.

## When you write in a started chat

Once you send a message in a started chat after the lead's last message
(including a steer or queued message into its running turn, from the desktop
composer or a phone), the chat is yours: the lead's `send` and `stop` refuse, its Stop leaves the chat alone, and
`list` and `wait` mark it `tookOver`. The lead can still read it, and turns you
start there never notify the lead. A scheduled task's run posting into the
chat is not you writing, and leaves it the lead's.

## How it runs

Started chats run through the same Remote chat and stream services a paired
phone uses, under an internal audience `chat:<leadChatId>`. That audience has
no device record, can't be reached over HTTP, and sends no device analytics.
Workspace permissions, model resolution, spending limits and idempotency
behave as they do for a phone turn.

A Bot's own conversation can also be a lead (see
[Bots that start chats](bots-start-chats.md): the `workspace_chats` Bot tool). Its chats record `startedBy` with `kind: "bot"` and the
Bot's id, its links carry `leadBotId`, and each start names the project
workspace (or existing managed worktree) to run in, which must be one the
person allowed that Bot in its Profile; a lead chat's starts can't name another workspace.
Such a chat runs under the stricter of that workspace's policy at the start
and the Bot's approval mode, which narrows it again on every turn. Its
endings are never posted as a chat notice: the Bot is told with an
unattended `routine:chatdone:` turn of its own (see
[Bots that start chats](bots-start-chats.md#hearing-back)).

Links live in `chat-orchestration.json` in Aiden's user data folder (mode
0600): each started chat's lead (and, for a Bot's, the Bot), title, ceiling, the person-took-over marker,
whether a tainted lead wrote in it, an owed notice and which finished turns the lead has already been told about. Deleting a
started chat drops its link; deleting a lead chat drops its started chats'
links, and those chats keep running under the lost-link ceiling. Chats a Bot
started are the exception: deleting the Bot's conversation (as deleting the
Bot does) keeps their links, so they keep the ceiling they started with.

After a quit, endings that were still waiting to be told (inside the
10-second group, before an idle lead woke, or after a notice failed because
the lead stayed busy or an error) are posted at the next start as one notice
per lead that is recorded without waking it; a lead whose group is already
gathering takes them into that notice instead, and an ending the lead's
`wait` returned meanwhile isn't posted. Only a lead that is gone ends what is
owed without telling it. Started chats'
interrupted turns show Resume in their own chats.
