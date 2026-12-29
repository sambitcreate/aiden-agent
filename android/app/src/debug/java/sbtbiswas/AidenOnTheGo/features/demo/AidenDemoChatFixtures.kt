package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import java.time.Instant

internal fun AidenDemoFixtures.rowsSorted(): List<AidenDemoChatRow> =
    rows.sortedWith(compareByDescending<AidenDemoChatRow> { it.updatedAt }.thenBy { it.id })

internal fun AidenDemoFixtures.rowById(id: String): AidenDemoChatRow? = rows.firstOrNull { it.id == id }

internal fun AidenDemoFixtures.chatStateFor(row: AidenDemoChatRow): String {
    val base = when (row.pattern) {
        0 -> "needs_approval"
        1 -> "working"
        2 -> "needs_input"
        else -> "idle"
    }
    if (row.id in answeredPromptChatIds && (base == "needs_approval" || base == "needs_input")) return "idle"
    return base
}

internal fun AidenDemoFixtures.summaryPayload(row: AidenDemoChatRow): Map<String, Any?> {
    val rowState = chatStateFor(row)
    val activity = when (rowState) {
        "needs_approval", "needs_input", "working" -> "active"
        else -> "idle"
    }
    val failed = row.pattern == 3 && row.id !in readChatIds
    val unread = when {
        row.id in readChatIds || row.id in answeredPromptChatIds -> false
        row.pattern == 3 || row.pattern == 4 -> true
        else -> false
    }
    val pinnedAt = pinByChat[row.id]
    val doneAt = doneByChat[row.id]
    val snoozedUntil = snoozeByChat[row.id]?.takeIf { it.isAfter(now) }
    val updatedAt = AidenDemoJson.ts(row.updatedAt)
    val startedAt = AidenDemoJson.ts(row.updatedAt.minusSeconds(120))
    val attentionAt = when {
        row.updatedAt.isAfter(now.minusSeconds(60)) -> updatedAt
        else -> updatedAt
    }
    val payload = AidenDemoJson.map(
        "id" to row.id,
        "workspaceId" to row.workspaceId,
        "title" to row.title,
        "titlePending" to false,
        "createdAt" to AidenDemoJson.ts(row.createdAt),
        "updatedAt" to updatedAt,
        "revision" to row.summaryRevision,
        "activity" to activity,
        "rowState" to rowState,
        "unread" to unread
    )
    if (rowState == "needs_approval" || rowState == "needs_input") {
        payload["attentionSince"] = attentionAt
        payload["runStartedAt"] = startedAt
    }
    if (rowState == "working") payload["runStartedAt"] = startedAt
    if (failed) payload["lastRunFailed"] = true
    if (unread || row.pattern == 3 || row.pattern == 4) {
        payload["lastAssistantAt"] = updatedAt
        payload["lastAssistantMessageId"] = "message_${row.id}_assistant"
    }
    payload["inboxSortAt"] = updatedAt
    val bucket = when {
        doneAt != null -> "done"
        snoozedUntil != null -> "snoozed"
        rowState == "needs_approval" || rowState == "needs_input" -> "needs_you"
        rowState == "working" -> "working"
        pinnedAt != null -> "pinned"
        failed -> "needs_you"
        unread && row.pattern == 4 -> "updates"
        else -> "earlier"
    }
    payload["inboxBucket"] = bucket
    if (snoozedUntil != null) payload["snoozedUntil"] = AidenDemoJson.ts(snoozedUntil)
    if (pinnedAt != null) payload["pinnedAt"] = AidenDemoJson.ts(pinnedAt)
    if (doneAt != null) payload["doneAt"] = AidenDemoJson.ts(doneAt)
    triageRevisionByChat[row.id]?.takeIf { it > 0 }?.let { payload["triageRevision"] = it }
    return payload
}

internal fun AidenDemoFixtures.chatSummariesPayload(limit: Int, cursor: String?): Map<String, Any?> {
    val all = rowsSorted().map(::summaryPayload)
    val offset = parseCursorOffset(cursor)
    val pageSize = limit.coerceIn(1, 200)
    val page = all.drop(offset).take(pageSize)
    val nextOffset = offset + page.size
    val payload = AidenDemoJson.map("summaries" to page)
    if (nextOffset < all.size) {
        payload["nextCursor"] = "cur_${nextOffset}.${"A".repeat(43)}"
    }
    return payload
}

internal fun AidenDemoFixtures.parseCursorOffset(cursor: String?): Int {
    if (cursor == null) return 0
    val raw = cursor.removePrefix("cur_").substringBefore('.')
    return raw.toIntOrNull()?.coerceAtLeast(0) ?: 0
}

internal fun AidenDemoFixtures.legacyChatsPayload(workspaceId: String?): Map<String, Any?> {
    val chats = rowsSorted()
        .filter { workspaceId == null || it.workspaceId == workspaceId }
        .map { row ->
            AidenDemoJson.map(
                "id" to row.id,
                "workspaceId" to row.workspaceId,
                "title" to row.title,
                "messages" to emptyList<Any?>(),
                "createdAt" to AidenDemoJson.ts(row.createdAt),
                "updatedAt" to AidenDemoJson.ts(row.updatedAt),
                "revision" to "chat_revision_${row.order + 1}"
            )
        }
    return AidenDemoJson.map("chats" to chats)
}

internal fun AidenDemoFixtures.markChatRead(chatId: String) {
    readChatIds += chatId
}

internal fun AidenDemoFixtures.triageReply(chatId: String, body: JsonObject?): AidenDemoReply {
    if (rowById(chatId) == null) return notFound()
    val current = triageRevisionByChat[chatId] ?: 0
    val ifRevision = body?.intValue("ifRevision")
    if (ifRevision != null && ifRevision != current && ifRevision != 0) {
        return AidenDemoReply.json(errorEnvelope("revision_conflict", "This chat changed since it was shown.", "request_triage", false), status = 409)
    }
    val nextRevision = current + 1
    triageRevisionByChat[chatId] = nextRevision
    body?.booleanValue("pinned")?.let { pinned ->
        if (pinned) pinByChat[chatId] = now else pinByChat.remove(chatId)
    }
    body?.booleanValue("done")?.let { done ->
        if (done) doneByChat[chatId] = now else doneByChat.remove(chatId)
    }
    body?.stringValue("restoreDoneAt")?.let { restored ->
        val parsed = runCatching { Instant.parse(restored) }.getOrNull()
        if (parsed != null) doneByChat[chatId] = parsed
    }
    if (body?.containsKey("snoozeUntil") == true) {
        val snooze = body["snoozeUntil"]
        if (snooze is JsonNull) {
            snoozeByChat.remove(chatId)
        } else {
            snooze.stringContent()?.let { raw ->
                runCatching { Instant.parse(raw) }.getOrNull()?.let { snoozeByChat[chatId] = it }
            }
        }
    }
    val payload = AidenDemoJson.map(
        "chatId" to chatId,
        "revision" to nextRevision,
        "updatedAt" to AidenDemoJson.ts(now)
    )
    pinByChat[chatId]?.let { payload["pinnedAt"] = AidenDemoJson.ts(it) }
    doneByChat[chatId]?.let { payload["doneAt"] = AidenDemoJson.ts(it) }
    snoozeByChat[chatId]?.let { payload["snoozedUntil"] = AidenDemoJson.ts(it) }
    return AidenDemoReply.json(payload)
}

internal fun AidenDemoFixtures.chatPayload(id: String): Map<String, Any?>? {
    forkChats[id]?.let { return it }
    val row = rowById(id)
    if (row != null) {
        return buildChat(
            id = row.id,
            workspaceId = row.workspaceId,
            title = row.title,
            row = row,
            messages = messagesFor(row)
        )
    }
    if (id == AidenDemoIds.CHAT_DEMO_NEW || extraMessages.containsKey(id)) {
        val selection = chatSelections[id]
        val baseMessages = baseNewChatMessages(id)
        val selectionProvider = selection?.providerId
        val selectionModel = selection?.modelId
        val selectionLevel = selection?.thinkingLevel
        val payload = AidenDemoJson.map(
            "id" to id,
            "workspaceId" to AidenDemoIds.WORKSPACE_APP,
            "title" to "New chat",
            "providerId" to selectionProvider,
            "modelId" to selectionModel,
            "thinkingLevel" to selectionLevel,
            "messages" to baseMessages + extraMessages[id].orEmpty(),
            "createdAt" to AidenDemoJson.ts(at(30 * 60)),
            "updatedAt" to AidenDemoJson.ts(now.plusSeconds(120L + turnCounter)),
            "revision" to "chat_revision_${id}_${chatRevisions[id] ?: 1}"
        )
        if (payload["providerId"] == null) payload.remove("providerId")
        if (payload["modelId"] == null) payload.remove("modelId")
        if (payload["thinkingLevel"] == null) payload.remove("thinkingLevel")
        return payload
    }
    return null
}

internal fun AidenDemoFixtures.baseNewChatMessages(id: String): List<Map<String, Any?>> = emptyList()

internal fun AidenDemoFixtures.buildChat(
    id: String,
    workspaceId: String,
    title: String,
    row: AidenDemoChatRow?,
    messages: List<Map<String, Any?>>,
    botId: String? = null,
    providerId: String? = null,
    modelId: String? = null,
    thinkingLevel: String? = null
): Map<String, Any?> {
    val selection = chatSelections[id]
    val resolvedProvider = when {
        botId != null -> providerId
        selection != null -> selection.providerId
        else -> providerId ?: if (id == AidenDemoIds.CHAT_DEMO_NEW) null else "demo"
    }
    val resolvedModel = when {
        botId != null -> modelId
        selection != null -> selection.modelId
        else -> modelId ?: if (id == AidenDemoIds.CHAT_DEMO_NEW) null else "demo-medium"
    }
    val resolvedLevel = when {
        botId != null -> null
        selection != null -> selection.thinkingLevel
        else -> thinkingLevel
    }
    val rowUpdatedAt = row?.updatedAt ?: at(30 * 60)
    val lastMessageAt = extraMessages[id]?.lastOrNull()?.get("createdAt") as? String
    val updatedAt = lastMessageAt ?: AidenDemoJson.ts(rowUpdatedAt)
    val payload = AidenDemoJson.map(
        "id" to id,
        "workspaceId" to workspaceId,
        "title" to title,
        "messages" to messages,
        "createdAt" to AidenDemoJson.ts(row?.createdAt ?: at(2 * 60 * 60)),
        "updatedAt" to updatedAt,
        "revision" to "chat_revision_${id}_${chatRevisions[id] ?: 1}"
    )
    if (botId != null) payload["botId"] = botId
    if (resolvedProvider != null && resolvedModel != null) {
        payload["providerId"] = resolvedProvider
        payload["modelId"] = resolvedModel
    }
    if (resolvedLevel != null && resolvedModel != null && botId == null) payload["thinkingLevel"] = resolvedLevel
    return payload
}

internal fun AidenDemoFixtures.messagesFor(row: AidenDemoChatRow): List<Map<String, Any?>> {
    val base = when (row.id) {
        AidenDemoIds.CHAT_STUDIO_5 -> {
            val intro = "I'll start with the upload flow.\n\n"
            val middle = "The retry gave up after the first timeout. I'll loop three times and note the fix.\n\n"
            val answer = "Uploads now retry a timed-out chunk up to three times before failing, and the release notes describe the fix. `UploaderTests` passes."
            val text = intro + middle + answer
            val firstOffset = intro.length
            val secondOffset = (intro + middle).length
            val updatedMs = row.updatedAt.toEpochMilli().toDouble()
            val startMs = updatedMs - 134_000.0
            val calls = listOf(
                Triple("read_file", "Sources/Upload/Uploader.swift", null),
                Triple("read_file", "Sources/Upload/UploadQueue.swift", null),
                Triple("read_file", "docs/release-notes.md", null),
                Triple("run_command", null, "git log -5 --oneline"),
                Triple("edit_file", "Sources/Upload/Uploader.swift", null),
                Triple("write_file", "docs/release-notes.md", null),
                Triple("run_command", null, "swift test --filter UploaderTests")
            )
            val span = 120_000.0 / calls.size
            val steps = calls.mapIndexed { index, call ->
                val startedAt = startMs + 4_000 + index * span
                val step = AidenDemoJson.map(
                    "id" to "tool-${index + 1}",
                    "order" to index,
                    "kind" to "tool",
                    "toolCallId" to "call-${index + 1}",
                    "toolName" to call.first,
                    "label" to call.first,
                    "status" to "completed",
                    "startedAt" to startedAt,
                    "updatedAt" to startedAt + span - 500,
                    "finishedAt" to startedAt + span - 500,
                    "durationMs" to span - 500,
                    "contentOffset" to if (index < 4) firstOffset else secondOffset
                )
                call.second?.let { step["target"] = it }
                call.third?.let { step["detail"] = it }
                if (index == 4) step["lineChanges"] = AidenDemoJson.map("additions" to 12, "deletions" to 4)
                if (index == 5) step["lineChanges"] = AidenDemoJson.map("additions" to 18, "deletions" to 0)
                step as Map<String, Any?>
            }
            listOf(
                AidenDemoJson.map(
                    "id" to "message_run_user", "role" to "user",
                    "createdAt" to AidenDemoJson.ts(row.createdAt),
                    "text" to "Draft release notes for the upload retry fix, and fix the retry while you're in there."
                ),
                AidenDemoJson.map(
                    "id" to "message_run_assistant", "role" to "assistant",
                    "createdAt" to AidenDemoJson.ts(row.updatedAt),
                    "text" to text,
                    "timeline" to AidenDemoJson.map(
                        "version" to 3,
                        "generationId" to "gen-run-1",
                        "status" to "completed",
                        "startedAt" to startMs,
                        "finishedAt" to updatedMs,
                        "steps" to steps
                    )
                )
            )
        }
        AidenDemoIds.CHAT_STUDIO_1 -> listOf(
            AidenDemoJson.map(
                "id" to "message_${row.id}_user", "role" to "user",
                "text" to "Fix the flaky upload test. Where do we stand?",
                "createdAt" to AidenDemoJson.ts(row.createdAt)
            ),
            AidenDemoJson.map(
                "id" to "message_${row.id}_assistant", "role" to "assistant",
                "text" to richMarkdownAnswer(),
                "createdAt" to AidenDemoJson.ts(row.updatedAt),
                "visuals" to listOf(
                    AidenDemoJson.map(
                        "id" to AidenDemoIds.VISUAL_WEEKLY,
                        "kind" to "html",
                        "title" to "Upload retries this week",
                        "fallbackText" to "Mon 42 · Tue 38 · Wed 17 · Thu 9 · Fri 4"
                    )
                )
            )
        )
        else -> listOf(
            AidenDemoJson.map(
                "id" to "message_${row.id}_user", "role" to "user",
                "text" to "${row.title}. Where do we stand?",
                "createdAt" to AidenDemoJson.ts(row.createdAt)
            ),
            AidenDemoJson.map(
                "id" to "message_${row.id}_assistant", "role" to "assistant",
                "text" to standardAnswer(row.title, row.pattern),
                "createdAt" to AidenDemoJson.ts(row.updatedAt)
            )
        )
    }
    val extras = extraMessages[row.id].orEmpty().map { message ->
        if (message.containsKey("id")) message else message + ("id" to "message_${row.id}_extra_${message.hashCode()}")
    }
    return base + extras
}

internal fun AidenDemoFixtures.richMarkdownAnswer(): String = """
## Fix the flaky upload test

I found the cause: the upload test waits on a timer that the fixture never advances.

### What changed

- Advance the clock in the fixture
- Drop the fixed sleep
- Retry a timed-out chunk up to three times

| Suite | Before | After |
| --- | ---: | ---: |
| UploaderTests | 4 failures in 20 runs | 20/20 passed |
| QueueTests | 2 failures in 20 runs | 20/20 passed |

> The failure was timing, not the retry policy.

See the [upload guide](https://example.com/upload) for the retry settings.

```swift
await clock.advance(by: .seconds(5))
let policy = RetryPolicy(attempts: 3, base: .seconds(1))
```

<svg viewBox="0 0 240 80" width="240" height="80" role="img" aria-label="Flaky test trend">
  <rect x="0" y="0" width="240" height="80" rx="12" fill="#eef2ff"/>
  <text x="16" y="34" font-size="14" fill="#1f2937">Upload test failures</text>
  <text x="16" y="60" font-size="22" fill="#3d6df2">4 → 0</text>
</svg>
    """.trimIndent()

internal fun AidenDemoFixtures.standardAnswer(title: String, pattern: Int): String = when (pattern) {
    1 -> "Here is a first pass on \"$title\".\n\n1. Ship the Inbox rework\n2. Cut the old shell\n3. Fold Bots into the same list\n\nThe risky item is step two.\n\n```text\npriority: shell → Inbox → Bots\n```"
    2 -> "The design review had three themes: spacing, empty states, and the composer. Spacing is mostly done: see the [spacing notes](https://example.com/spacing).\n\n> Keep the composer quiet until there is something to say.\n\n- Spacing\n- Empty states\n- Composer"
    3 -> "I tried to refactor the settings screen, but the last test run failed before the change landed.\n\n```text\nSettingsScreenTests: expected 12 rows, found 9\n```\n\nRetry once the missing section is back."
    else -> "Here is where we stand on \"$title\".\n\n- The current state is stable\n- The next step is to verify on device\n\nSee the [notes](https://example.com/notes) for details."
}

internal fun AidenDemoFixtures.messagesWindowPayload(chatId: String, limit: Int, before: String?): Map<String, Any?>? {
    val chat = chatPayload(chatId) ?: return null
    val all = (chat["messages"] as? List<*>)?.filterIsInstance<Map<String, Any?>>().orEmpty()
    val end = if (before == null) all.size else all.indexOfFirst { it["id"] == before }.takeIf { it >= 0 } ?: all.size
    val start = (end - limit).coerceAtLeast(0)
    val page = all.subList(start, end)
    val payload = AidenDemoJson.map(
        "chatId" to chatId,
        "revision" to chat["revision"],
        "messages" to page,
        "hasOlder" to (start > 0),
        "workspaceId" to chat["workspaceId"],
        "title" to chat["title"],
        "createdAt" to chat["createdAt"],
        "updatedAt" to chat["updatedAt"]
    )
    (chat["providerId"] as? String)?.let { payload["providerId"] = it }
    (chat["modelId"] as? String)?.let { payload["modelId"] = it }
    (chat["botId"] as? String)?.let { payload["botId"] = it }
    (chat["thinkingLevel"] as? String)?.let { payload["thinkingLevel"] = it }
    (chat["forkedFrom"] as? Map<*, *>)?.let { payload["forkedFrom"] = it }
    return payload
}

internal fun AidenDemoFixtures.tasksPayload(chatId: String): Map<String, Any?> {
    val (tasks, available) = if (chatId in extraMessages || chatId == AidenDemoIds.CHAT_DEMO_NEW) {
        listOf(
            AidenDemoJson.map("id" to 1, "subject" to "Read the upload flow", "status" to "completed"),
            AidenDemoJson.map(
                "id" to 2,
                "subject" to "Retry a timed-out chunk",
                "status" to "in_progress",
                "activeForm" to "Retrying a timed-out chunk"
            ),
            AidenDemoJson.map("id" to 3, "subject" to "Run the uploader tests", "status" to "pending")
        ) to true
    } else {
        listOf(
            AidenDemoJson.map("id" to 1, "subject" to "Inspect the workspace", "status" to "completed"),
            AidenDemoJson.map(
                "id" to 2,
                "subject" to "Make the change",
                "status" to "in_progress",
                "activeForm" to "Making the change"
            ),
            AidenDemoJson.map("id" to 3, "subject" to "Verify the tests", "status" to "pending")
        ) to true
    }
    val payload = AidenDemoJson.map(
        "version" to 1,
        "chatId" to chatId,
        "availability" to if (available) "ready" else "unavailable",
        "epoch" to "epoch_run",
        "revision" to 1,
        "updatedAt" to AidenDemoJson.ts(now),
        "tasks" to tasks
    )
    return payload
}

internal fun AidenDemoFixtures.agentsPayload(chatId: String, turnId: String?): Map<String, Any?> = AidenDemoJson.map(
    "version" to 1,
    "chatId" to chatId,
    "turnId" to (turnId ?: "turn_demo_current"),
    "previousTurns" to emptyList<Any?>(),
    "availability" to "ready",
    "epoch" to "epoch_run",
    "revision" to 1,
    "updatedAt" to AidenDemoJson.ts(now),
    "agents" to emptyList<Any?>()
)

internal fun AidenDemoFixtures.chatSkillsPayload(): Map<String, Any?> {
    val invocation = "sk1_" + "a".repeat(43)
    return AidenDemoJson.map(
        "skills" to listOf(
            AidenDemoJson.map(
                "invocationId" to invocation,
                "name" to "review-code",
                "description" to "Review the current changes for bugs, regressions, and style drift.",
                "source" to "workspace",
                "available" to true
            )
        )
    )
}

internal fun AidenDemoFixtures.forkChat(sourceId: String, body: JsonObject?): AidenDemoReply {
    val source = chatPayload(sourceId) ?: return notFound()
    val messageId = body?.stringValue("messageId") ?: return invalidRequest("Missing messageId")
    val position = body.stringValue("position") ?: "after"
    val messages = (source["messages"] as? List<*>)?.filterIsInstance<Map<String, Any?>>().orEmpty()
    val index = messages.indexOfFirst { it["id"] == messageId }
    if (index < 0) return invalidRequest("Unknown messageId")
    val forkId = "${sourceId}_fork_${forkCounter++}"
    val kept = if (position == "before") messages.take(index) else messages.take(index + 1)
    val forkMessages = kept.map { message ->
        val copy = message.toMutableMap()
        copy["id"] = "${message["id"]}_fork_${forkCounter}"
        copy
    }
    val lastMessageId = (forkMessages.lastOrNull()?.get("id") as? String) ?: "message_fork"
    val summaryRequest = body.objectAt("summary")
    val forkAt = AidenDemoJson.ts(now)
    val lineage = AidenDemoJson.map(
        "chatId" to sourceId,
        "messageId" to messageId,
        "position" to position,
        "at" to forkAt
    )
    if (summaryRequest != null) {
        val summary = AidenDemoJson.map(
            "state" to "ready",
            "afterMessageId" to lastMessageId,
            "text" to "A concise summary of the source conversation."
        )
        summaryRequest.stringValue("focus")?.takeIf { it.isNotBlank() }?.let { summary["focus"] = it }
        lineage["summary"] = summary
    }
    val fork = AidenDemoJson.map(
        "id" to forkId,
        "workspaceId" to source["workspaceId"],
        "title" to "${source["title"]} (fork)",
        "messages" to forkMessages,
        "createdAt" to forkAt,
        "updatedAt" to forkAt,
        "revision" to "chat_revision_$forkId",
        "forkedFrom" to lineage
    )
    (source["providerId"] as? String)?.let { fork["providerId"] = it }
    (source["modelId"] as? String)?.let { fork["modelId"] = it }
    (source["thinkingLevel"] as? String)?.let { fork["thinkingLevel"] = it }
    forkChats[forkId] = fork
    return AidenDemoReply.json(AidenDemoJson.map("chat" to fork), status = 201)
}

internal fun AidenDemoFixtures.forkSummaryAction(chatId: String, action: String): AidenDemoReply {
    if (action == "cancel") return AidenDemoReply.json(AidenDemoJson.map("cancelled" to false))
    val chat = chatPayload(chatId) ?: return notFound()
    return AidenDemoReply.json(chat)
}

internal fun AidenDemoFixtures.deleteChat(chatId: String): AidenDemoReply = AidenDemoReply.empty(204)

internal fun AidenDemoFixtures.createChat(body: JsonObject?): AidenDemoReply {
    val workspaceId = body?.stringValue("workspaceId")?.takeIf { it.isNotBlank() } ?: AidenDemoIds.WORKSPACE_APP
    val providerId = body?.stringValue("providerId")
    val modelId = body?.stringValue("modelId")
    val nowIso = AidenDemoJson.ts(now)
    val created = AidenDemoJson.map(
        "id" to AidenDemoIds.CHAT_DEMO_NEW,
        "workspaceId" to if (body?.booleanValue("noWorkspace") == true) AidenDemoIds.WORKSPACE_NO_WORKSPACE else workspaceId,
        "title" to "New chat",
        "messages" to emptyList<Any?>(),
        "createdAt" to nowIso,
        "updatedAt" to nowIso,
        "revision" to "chat_revision_new"
    )
    if (providerId != null && modelId != null) {
        created["providerId"] = providerId
        created["modelId"] = modelId
    }
    return AidenDemoReply.json(created, status = 201)
}
