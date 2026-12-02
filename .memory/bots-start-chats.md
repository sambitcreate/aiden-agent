# Bots that start chats — 2026-11-29

Plan: `docs/plans/bots-start-chats-plan.md`. Owner wants a Bot tool that starts ordinary Aiden chats in chosen workspaces, existing managed worktrees or new worktrees (not the Bot itself working in the project). Owner approved the recommended answers: unattended (routine/wake-up) starts only in Always-allow workspaces; per-Bot setting off by default; started chat is plain Aiden.

## PR 1 (hidden core), built on feature/bots-start-threads-aiden-6766a5
- Lead = the Bot's own conversation chat id. Audience stays `chat:<botChatId>`, so links, `childrenOf`, 30-min prompts, `leadChatTurn`, no analytics all apply unchanged.
- `ChatStartedByV1` is a union: `{kind:"chat", chatId}` | `{kind:"bot", botId, chatId}` (chatId = Bot's conversation). Strict parser, exact key sets. Renderer consumers still read `.chatId` (label shows the Bot chat's title = Bot name until PR 4).
- `AidenRemoteChatService` option `botOfChat(chatId)` (main: `chatStore.getMeta(id)?.botId`) makes create record `kind:"bot"`. Not wired on `aiden serve`.
- `ChatLink.leadBotId?` (BOT_ID regex); `update` refuses changing/dropping it; damaged value drops the whole link (fail closed → lost-link Ask ceiling).
- `ChildChatLead.workspaceId` optional + `botId`; `ChildChatStartRequest.place`; dependency `place(lead, workspaceId)`. Chat leads refuse a `place` other than their own workspace. `child_chats` tool builds requests field by field, so `place` isn't reachable from it.
- `chat-orchestration/bot-lead.ts`: `botLeadCeiling(mode)` = Bot mode + all Mac grants (workspace supplies grants), `botStartPlace(ports, lead, id)` refuses unknown, scratch/noWorkspace/no-folder, not-allowed; ceiling = narrow(workspace policy, Bot ceiling). Bot homes are not config workspaces, so they can't be targets.
- Main: `child-chats-main` lead() for Bot chats (title = Bot name, mode = `effectiveApprovalMode(settings, true)`), `allowed: async () => false` until PR 2. `links-main` per-turn lead ceiling for a Bot chat = Bot mode now.
- `ChildChatCompletions`: Bot-led endings stay `owed`, never grouped/posted, skipped by `recoverOwed` (PR 3 delivers via `sessions.send`).
- Tests: child-chats (Bot start, Ask-mode Bot can't get Never-ask work, refusals, worktree replay, chat lead can't name another place), links, completion-delivery, chat-store-core, aiden-remote-chats.

## Open for later PRs
- PR 2: per-Bot workspace list (Ask each time / Always allow) replacing the `false` allow port; Bot tool candidate; ingress rules; allow-list target kind.
- Bot deletion doesn't drop its links yet (stored ceiling holds; leadCeiling undefined once the chat is gone). Handle with PR 3's Pause/Stop work.

## PR 2 (branch feature/bots-start-chats-2-tool, stacked on PR 1)

- Tool `workspace_chats` in `main/services/bot-workspace-chats/` (tool.ts, candidate.ts, tool-main.ts); list store places.ts / places-main.ts (`bot-chat-places.json`); IPC `bots:chatPlaces` / `bots:setChatPlaces` in `main/handlers/bot-workspace-chats.ts`; Profile dialog `renderer/main/bots/bot-chat-places.tsx`.
- Unattended turns: tool refuses Ask places itself (no card left waiting). Cap 5 working chats. Refused chats keep their index with `place: undefined` so `childChatKey` stays stable.
- Verdict: off on Telegram/peer; botMessage turns may follow but not start.
- Tests: `npm run test:bot-workspace-chats` (registered in test:serial and scripts/ci-test-registry.json). Worktree needs `npm run build:lease-flock` etc. before bot-delete tests pass locally.

## PR 3 (branch feature/bots-start-chats-3-hearing-back)

- Endings → Bot via `ChildChatCompletions` `toBot` port (wired in child-chats-main to `botSessionRuntime().send` with `label`, `ifNotInterrupted`). Request id `routine:chatdone:<sha256(sorted chatId:runId)[:32]>` (`BOT_CHAT_ENDING_REQUEST_PREFIX`) so all routine-prefix checks (memory, owner words, quiet submissions, unattended) apply for free.
- Bot flush tells every owed ending for that lead (held ones ride along). Quiet (after Stop/Pause) → marked told without a turn; cleared when the Bot starts another chat (`started` dep → `leadChatResumed`).
- Stop: `botTurnIntents.onIntent("stopping")` in bot-session-main → `botStopped`; Pause: afterBotPaused step; Delete: `stopDeletedBotChats` delete effect (stops chats, keeps links so the approval ceiling survives). Review fixes: place ids must match exactly (no trim); `send` follows the list and Ask rule; Ask each time is `explicitOnly` in every mode; ending turns (`routine:chatdone:`) get no routine notepad, task id or go-ahead; Profile list refetches while any chat works.

## PR 4 (branch feature/bots-start-chats-4-desktop-ui)

- Lineage labels `startedByLabel`/`fromLeadLabel` (chat-lineage.ts) used by chat-pane header (button → botChatPath) and chat-sidebar (useBots enabled only when a bot-started chat exists).
- Profile dialog lists Chats it started via `bots:startedChats` / `bots:stopStartedChat` (child-chats-main `botStartedChats`, `stopBotStartedChat`); root-view invalidates `["bot-started-chats"]` on `chats:child-chats-changed`.
- No Playwright spec; native clients don't read startedBy.
