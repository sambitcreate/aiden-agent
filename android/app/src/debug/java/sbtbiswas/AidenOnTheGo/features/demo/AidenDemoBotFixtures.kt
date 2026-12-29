package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonObject
import java.time.Instant
import java.util.Locale

internal fun AidenDemoFixtures.botListPayload(): Map<String, Any?> {
    val payload = AidenDemoJson.map(
        "bots" to bots.values.map { it.summaryPayload() },
        "maxBots" to 256
    )
    if (scenario == AidenDemoScenario.BOT_UX) {
        payload["messaging"] = AidenDemoJson.map("enabled" to true)
    }
    return payload
}

internal fun AidenDemoFixtures.botPayload(botId: String): Map<String, Any?>? = bots[botId]?.detailPayload(scenario)

internal fun AidenDemoFixtures.botSessionPayload(botId: String): Map<String, Any?>? = bots[botId]?.sessionPayload()

internal fun AidenDemoFixtures.botConversationsPayload(query: String?, botIdFilter: String?): Map<String, Any?> {
    val conversations = bots.values.map { bot ->
        val activityState = when {
            bot.isRunningBot -> "running"
            else -> "idle"
        }
        AidenDemoJson.map(
            "chatId" to "chat_${bot.id}",
            "botId" to bot.id,
            "title" to bot.name,
            "preview" to (bot.routinePreview ?: bot.purpose),
            "activityState" to activityState,
            "canRespondToApproval" to false,
            "createdAt" to AidenDemoJson.ts(bot.createdAt),
            "updatedAt" to AidenDemoJson.ts(bot.updatedAt),
            "revision" to "bot_conversation_revision_${bot.revision}"
        )
    }.filter { conversation ->
        val id = conversation["botId"] as? String
        val title = conversation["title"] as? String ?: ""
        val preview = conversation["preview"] as? String ?: ""
        val matchesBot = botIdFilter == null || id == botIdFilter
        val search = query?.trim().orEmpty()
        matchesBot && (search.isEmpty() || title.contains(search, ignoreCase = true) || preview.contains(search, ignoreCase = true))
    }.sortedByDescending { it["updatedAt"] as? String ?: "" }
    return AidenDemoJson.map("conversations" to conversations)
}

internal fun AidenDemoFixtures.botCreateChatPayload(botId: String): Map<String, Any?>? {
    val bot = bots[botId] ?: return null
    val nowIso = AidenDemoJson.ts(now)
    val id = "chat_${bot.id}_new"
    val chat = AidenDemoJson.map(
        "id" to id,
        "workspaceId" to AidenDemoIds.WORKSPACE_APP,
        "botId" to bot.id,
        "title" to bot.name,
        "providerId" to "provider_demo",
        "modelId" to "model_demo",
        "messages" to emptyList<Any?>(),
        "createdAt" to nowIso,
        "updatedAt" to nowIso,
        "revision" to "chat_revision_$id"
    )
    return AidenDemoJson.map("chat" to chat)
}

internal fun AidenDemoFixtures.botRoutinesPayload(botId: String): Map<String, Any?>? =
    bots[botId]?.routinesPayload()

internal fun AidenDemoFixtures.botRoutinePayload(botId: String, routineId: String): Map<String, Any?>? =
    bots[botId]?.routines?.firstOrNull { it["id"] == routineId }?.let { routine -> routine.mapValues { it.value } }

internal fun AidenDemoFixtures.updateBotRoutine(botId: String, routineId: String, body: JsonObject?): AidenDemoReply? {
    val bot = bots[botId] ?: return null
    val routine = bot.routines.firstOrNull { it["id"] == routineId } ?: return notFound()
    body?.booleanValue("enabled")?.let { routine["enabled"] = it }
    body?.stringValue("name")?.let { routine["name"] = it }
    body?.stringValue("message")?.let { routine["message"] = it }
    body?.stringValue("label")?.let { routine["label"] = it }
    val currentRevision = (routine["revision"] as? String)?.substringAfterLast('_')?.toIntOrNull() ?: 1
    routine["revision"] = "routine_revision_${currentRevision + 1}"
    routine["updatedAt"] = AidenDemoJson.ts(now)
    return AidenDemoReply.json(routine)
}

internal fun AidenDemoFixtures.createBotRoutine(botId: String, body: JsonObject?): AidenDemoReply? {
    val bot = bots[botId] ?: return null
    val id = "routine_demo_${bot.routines.size + 1}"
    val routine = AidenDemoJson.map(
        "id" to id,
        "botId" to botId,
        "name" to (body?.stringValue("name") ?: "New routine"),
        "message" to (body?.stringValue("message") ?: "Check what needs attention."),
        "schedule" to (body?.objectAt("schedule") ?: AidenDemoJson.map("kind" to "daily", "time" to "09:00")),
        "timezone" to (body?.stringValue("timezone") ?: "America/Los_Angeles"),
        "label" to "Every day at 9:00 AM",
        "enabled" to true,
        "updatedAt" to AidenDemoJson.ts(now),
        "revision" to "routine_revision_1"
    )
    bot.routines += routine
    return AidenDemoReply.json(routine, status = 201)
}

internal fun AidenDemoFixtures.deleteBotRoutine(botId: String, routineId: String): Boolean {
    val bot = bots[botId] ?: return false
    return bot.routines.removeAll { it["id"] == routineId }
}

internal fun AidenDemoFixtures.botMemoryPayload(botId: String): Map<String, Any?>? = bots[botId]?.memoryPayload()

internal fun AidenDemoFixtures.editBotMemory(botId: String, body: JsonObject?, idempotencyKey: String?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val edit = body?.objectAt("edit") ?: return invalidRequest("Missing memory edit")
    when (val kind = edit.stringValue("kind")) {
        "clear" -> {
            bot.memory.memory.entries.clear()
            bot.memory.user.entries.clear()
        }
        "remove" -> {
            val target = edit.stringValue("target")
            val entryId = edit.stringValue("entryId")
            val group = when (target) {
                "memory" -> bot.memory.memory
                "user" -> bot.memory.user
                else -> return invalidRequest("Invalid memory target")
            }
            if (group.entries.none { it.id == entryId }) {
                return AidenDemoReply.json(
                    errorEnvelope("memory_entry_not_found", "That memory changed since it was read.", "request_memory_edit", false),
                    status = 404
                )
            }
            group.entries.removeAll { it.id == entryId }
        }
        "replace" -> {
            val target = edit.stringValue("target")
            val entryId = edit.stringValue("entryId")
            val text = edit.stringValue("text") ?: return invalidRequest("Missing memory text")
            val group = when (target) {
                "memory" -> bot.memory.memory
                "user" -> bot.memory.user
                else -> return invalidRequest("Invalid memory target")
            }
            val existingIndex = group.entries.indexOfFirst { it.id == entryId }
            if (existingIndex < 0) {
                return AidenDemoReply.json(
                    errorEnvelope("memory_entry_not_found", "That memory changed since it was read.", "request_memory_edit", false),
                    status = 404
                )
            }
            group.entries[existingIndex] = AidenDemoMemoryEntry(
                id = AidenDemoContent.hex16("edited-${bot.memory.edits}-$text"),
                text = text
            )
        }
        else -> return invalidRequest("Unknown memory edit kind $kind")
    }
    bot.memory.edits += 1
    bot.memory.revision = String.format(Locale.US, "d3e0a1b2%08x", bot.memory.edits)
    bot.memory.updatedAt = now
    val view = bot.memoryPayload()
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "ok" to true,
            "view" to view
        )
    )
}

internal fun AidenDemoFixtures.botOpenWorkPayload(botId: String): Map<String, Any?>? = bots[botId]?.openWorkPayload()

internal fun AidenDemoFixtures.botOpenWorkEvidence(botId: String, itemId: String, kind: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val item = bot.openWorkItems.firstOrNull { it["id"] == itemId } ?: return notFound()
    val title = item["title"] as? String ?: "Work item"
    val text = if (kind == "source") "Review the project brief and note any open questions." else "The brief is reviewed. Two assumptions need follow-up."
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "itemId" to itemId,
            "kind" to kind,
            "submissionId" to "10",
            "entryId" to if (kind == "source") "11" else "12",
            "title" to if (kind == "source") "Source request" else "Result",
            "text" to text,
            "truncated" to false,
            "createdAt" to now.toEpochMilli()
        ).also { if (title.isEmpty()) it["title"] = "Source request" }
    )
}

internal fun AidenDemoFixtures.mutateBotOpenWork(botId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val mutationId = body?.stringValue("mutationId") ?: return invalidRequest("Missing mutationId")
    val action = body.stringValue("action") ?: return invalidRequest("Missing action")
    val requestedItemId = body.stringValue("id")
    if (requestedItemId != null && bot.openWorkItems.none { it["id"] == requestedItemId }) {
        return AidenDemoReply.json(
            AidenDemoJson.map(
                "ok" to false,
                "code" to "not_found",
                "error" to "That work item is no longer open."
            )
        )
    }
    var resultItemId: String? = requestedItemId
    when (action) {
        "add" -> {
            val id = AidenDemoContent.generatedUuid("open-work-added-$mutationId")
            val title = body.stringValue("title") ?: "Work item"
            val note = body.stringValue("note") ?: ""
            bot.openWorkItems.add(
                AidenDemoJson.map(
                    "id" to id,
                    "revision" to "item-1",
                    "title" to title,
                    "note" to note,
                    "state" to "open",
                    "createdAt" to now.toEpochMilli(),
                    "updatedAt" to now.toEpochMilli(),
                    "source" to AidenDemoJson.map("kind" to "person", "submissionId" to "14", "entryId" to "15"),
                    "links" to listOf(AidenDemoJson.map("kind" to "source", "submissionId" to "14", "entryId" to "15")),
                    "execution" to AidenDemoJson.map("state" to "idle", "canStop" to false)
                )
            )
            bot.openWorkUndo.add(
                AidenDemoJson.map(
                    "mutationId" to mutationId,
                    "itemId" to id,
                    "expectedRevision" to "item-1",
                    "expiresAt" to now.plusSeconds(300).toEpochMilli()
                )
            )
            resultItemId = id
        }
        "edit" -> {
            val item = bot.openWorkItems.firstOrNull { it["id"] == requestedItemId }
            val patch = body.objectAt("patch")
            if (item != null && patch != null) {
                patch.stringValue("title")?.let { item["title"] = it }
                patch.stringValue("note")?.let { item["note"] = it }
                patch.stringValue("state")?.let { state ->
                    item["state"] = state
                    if (state == "waiting") {
                        item["waitingReason"] = patch.stringValue("waitingReason") ?: "Waiting for an update"
                    } else {
                        item.remove("waitingReason")
                    }
                }
                item["revision"] = "item-${now.toEpochMilli()}"
                item["updatedAt"] = now.toEpochMilli()
            }
            bot.openWorkUndo.removeAll { it["itemId"] == requestedItemId }
        }
        "dismiss" -> {
            val index = bot.openWorkItems.indexOfFirst { it["id"] == requestedItemId }
            if (index >= 0) {
                val item = bot.openWorkItems.removeAt(index)
                item["state"] = "dismissed"
                item.remove("waitingReason")
                item["revision"] = "item-${now.toEpochMilli()}"
                item["updatedAt"] = now.toEpochMilli()
                bot.openWorkItems.add(index, item)
            }
            bot.openWorkUndo.removeAll { it["itemId"] == requestedItemId }
        }
        "undo" -> {
            val undoOf = body.stringValue("undoOf")
            val undoIndex = bot.openWorkUndo.indexOfFirst { it["mutationId"] == undoOf }
            if (undoIndex >= 0) {
                val undo = bot.openWorkUndo.removeAt(undoIndex)
                val itemId = undo["itemId"] as? String
                bot.openWorkItems.removeAll { it["id"] == itemId }
                resultItemId = null
            }
        }
        "stop", "stop_and_dismiss" -> {
            val item = bot.openWorkItems.firstOrNull { it["id"] == requestedItemId }
            if (item != null) {
                @Suppress("UNCHECKED_CAST")
                val execMap = item["execution"] as? MutableMap<String, Any?>
                if (execMap != null) {
                    execMap["state"] = "idle"
                    execMap["canStop"] = false
                    execMap.remove("blockedReason")
                }
                item.remove("waitingReason")
                if (action == "stop_and_dismiss") {
                    item["state"] = "dismissed"
                    item.remove("completion")
                } else {
                    item["state"] = "done"
                    item["completion"] = AidenDemoJson.map("by" to "person", "at" to now.toEpochMilli())
                }
                item["revision"] = "item-${now.toEpochMilli()}"
                item["updatedAt"] = now.toEpochMilli()
            }
            bot.openWorkUndo.removeAll { it["itemId"] == requestedItemId }
        }
        else -> return invalidRequest("Unknown open-work action")
    }
    bot.openWorkRevision = "snapshot-${now.toEpochMilli()}"
    val snapshot = bot.openWorkPayload()
    val payload = AidenDemoJson.map(
        "ok" to true,
        "mutationId" to mutationId,
        "replayed" to false,
        "snapshot" to snapshot
    )
    resultItemId?.let { payload["itemId"] = it }
    if (action == "add") {
        bot.openWorkUndo.lastOrNull()?.let { payload["undo"] = it }
    }
    if (action == "stop" || action == "stop_and_dismiss") {
        payload["stop"] = AidenDemoJson.map(
            "mutationId" to mutationId,
            "state" to "stopped",
            "requestedAt" to now.toEpochMilli(),
            "finishedAt" to now.toEpochMilli()
        )
    }
    return AidenDemoReply.json(payload)
}

internal fun AidenDemoFixtures.botWatchesPayload(botId: String): Map<String, Any?>? {
    val bot = bots[botId] ?: return null
    return AidenDemoJson.map(
        "supported" to true,
        "templates" to watchTemplatesPayload(),
        "watches" to bot.watches
    )
}

internal fun AidenDemoFixtures.watchTemplatesPayload(): List<Map<String, Any?>> = listOf(
    AidenDemoJson.map(
        "id" to "mail_messages",
        "title" to "Mail messages",
        "description" to "Watch a selected local Mail mailbox for new messages and meaningful changes.",
        "kind" to "email",
        "available" to true,
        "intervals" to listOf(15, 30, 60)
    ),
    AidenDemoJson.map(
        "id" to "calendar_upcoming",
        "title" to "Upcoming calendar events",
        "description" to "Watch timed events entering an upcoming window.",
        "kind" to "calendar",
        "available" to false,
        "unavailableReason" to "Calendar watches are not available yet.",
        "intervals" to listOf(15, 30, 60)
    )
)

internal fun AidenDemoFixtures.botWatchSourcesPayload(): Map<String, Any?> = AidenDemoJson.map(
    "choices" to listOf(
        AidenDemoJson.map(
            "id" to "22222222-2222-4222-8222-222222222222",
            "templateId" to "mail_messages",
            "providerLabel" to "iMCP Mail",
            "accountLabel" to "person@example.test",
            "resourceLabel" to "Inbox",
            "available" to true
        )
    ),
    "unavailableReasons" to listOf("Calendar watches require verified exact-account identity.")
)

internal fun AidenDemoFixtures.botWatchPayload(botId: String, id: String): Map<String, Any?>? =
    bots[botId]?.watches?.firstOrNull { it["id"] == id }

internal fun AidenDemoFixtures.saveBotWatch(botId: String, id: String?, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val requestBody = body ?: return invalidRequest("Missing mutationId")
    val mutationId = requestBody.stringValue("mutationId") ?: return invalidRequest("Missing mutationId")
    if (id == null) {
        val watch = AidenDemoJson.map(
            "id" to mutationId,
            "botId" to botId,
            "revision" to now.toEpochMilli().toString(),
            "name" to (requestBody.stringValue("name") ?: "New watch"),
            "prompt" to (requestBody.stringValue("prompt") ?: "Tell me what changed."),
            "templateId" to "mail_messages",
            "condition" to (requestBody.objectAt("condition") ?: AidenDemoJson.map(
                "kind" to "email", "sender" to "sender@example.test", "unreadOnly" to true
            )),
            "everyMinutes" to (requestBody.intValue("everyMinutes") ?: 15),
            "source" to AidenDemoJson.map(
                "providerLabel" to "iMCP Mail",
                "accountLabel" to "person@example.test",
                "resourceLabel" to "Inbox"
            ),
            "enabled" to true,
            "state" to "unchanged",
            "lastCheckAt" to now.toEpochMilli(),
            "nextCheckAt" to now.plusSeconds(900).toEpochMilli()
        )
        bot.watches += watch
        return AidenDemoReply.json(watch, status = 201)
    }
    val existing = bot.watches.firstOrNull { it["id"] == id } ?: return notFound()
    requestBody.stringValue("name")?.let { existing["name"] = it }
    requestBody.stringValue("prompt")?.let { existing["prompt"] = it }
    requestBody.intValue("everyMinutes")?.let { existing["everyMinutes"] = it }
    requestBody.objectAt("condition")?.let { existing["condition"] = it }
    existing["revision"] = (existing["revision"] as? String)?.toLongOrNull()?.plus(1)?.toString() ?: now.toEpochMilli().toString()
    return AidenDemoReply.json(existing)
}

internal fun AidenDemoFixtures.setBotWatchEnabled(botId: String, id: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val watch = bot.watches.firstOrNull { it["id"] == id } ?: return notFound()
    body?.booleanValue("enabled")?.let { watch["enabled"] = it }
    watch["revision"] = (watch["revision"] as? String)?.toLongOrNull()?.plus(1)?.toString() ?: now.toEpochMilli().toString()
    watch["state"] = if (body?.booleanValue("enabled") == false) "paused" else "unchanged"
    return AidenDemoReply.json(watch)
}

internal fun AidenDemoFixtures.deleteBotWatch(botId: String, id: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val watch = bot.watches.firstOrNull { it["id"] == id } ?: return notFound()
    val revision = watch["revision"] as? String ?: now.toEpochMilli().toString()
    bot.watches.removeAll { it["id"] == id }
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "id" to id,
            "revision" to "deleted:$revision",
            "removed" to true
        )
    )
}

internal fun AidenDemoFixtures.testBotWatch(botId: String, body: JsonObject?): AidenDemoReply {
    if (bots[botId] == null) return notFound()
    val exists = body?.stringValue("id")?.let { id -> bots[botId]?.watches?.any { it["id"] == id } == true } ?: true
    if (!exists) return notFound()
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "checkedAt" to now.toEpochMilli(),
            "result" to "changed",
            "itemCount" to 2,
            "changeCount" to 1,
            "preview" to listOf("Project update", "Planning notes")
        )
    )
}

internal fun AidenDemoFixtures.runBotWatch(botId: String, id: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val watch = bot.watches.firstOrNull { it["id"] == id } ?: return notFound()
    val nextRevision = (watch["revision"] as? String)?.toLongOrNull()?.plus(1)?.toString() ?: now.toEpochMilli().toString()
    watch["revision"] = nextRevision
    if (body?.containsKey("mutationId") == true) {
        // The request's mutation id is separate from the watch revision.
    }
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "id" to id,
            "revision" to nextRevision,
            "admitted" to true
        )
    )
}

internal fun AidenDemoFixtures.botPeersPayload(botId: String): Map<String, Any?>? = bots[botId]?.peerSettingsPayload()

internal fun AidenDemoFixtures.botPeerCatalogPayload(botId: String): Map<String, Any?>? {
    val bot = bots[botId] ?: return null
    val peer = bots.values.firstOrNull { it.id != bot.id } ?: return null
    return bot.peerCatalogPayload(peer)
}

internal fun AidenDemoFixtures.mutateBotPeers(botId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val mutationId = body?.stringValue("mutationId") ?: return invalidRequest("Missing mutationId")
    val action = body.stringValue("action") ?: "describe"
    if (action == "revoke") {
        val pairId = body.stringValue("pairId")
        bot.peerPairs.removeAll { it["id"] == pairId }
    } else if (action == "approve") {
        val peerBotId = body.stringValue("peerBotId")
        val peer = bots[peerBotId]
        if (peer != null) {
            bot.peerPairs.removeAll { (it["peer"] as? Map<*, *>)?.get("botId") == peer.id }
            bot.peerPairs += AidenDemoJson.map(
                "id" to "pair_${bot.id}_${peer.id}",
                "revision" to "pair_v${bot.revision + 1}",
                "peer" to AidenDemoJson.map("botId" to peer.id, "name" to peer.name),
                "approvedAt" to now.toEpochMilli()
            )
        }
    } else {
        body.stringValue("routingDescription")?.let { bot.peerRoutingDescription = it }
    }
    bot.peerRevision = "peers_v${bot.revision + 2}"
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "ok" to true,
            "mutationId" to mutationId,
            "replayed" to false,
            "snapshot" to bot.peerSettingsPayload()
        )
    )
}

internal fun AidenDemoFixtures.botPeerExchangesPayload(botId: String): Map<String, Any?>? = bots[botId]?.peerExchangesPayload()

internal fun AidenDemoFixtures.botPeerExchangeDetail(botId: String, exchangeId: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val existing = bot.peerExchanges.firstOrNull { it["id"] == exchangeId } ?: return notFound()
    val detail = existing.toMutableMap()
    val sender = existing["sender"] as? Map<*, *>
    val recipient = existing["recipient"] as? Map<*, *>
    detail["request"] = AidenDemoJson.map(
        "text" to "Summarize the changed meetings and identify scheduling conflicts."
    )
    detail["result"] = AidenDemoJson.map(
        "outcome" to "completed",
        "text" to "The review moved to 10 AM; it overlaps the planning meeting by 30 minutes.",
        "truncated" to false,
        "createdAt" to now.minusSeconds(300).toEpochMilli()
    )
    if (sender == null || recipient == null) return notFound()
    return AidenDemoReply.json(detail)
}

internal fun AidenDemoFixtures.stopBotPeerExchange(botId: String, exchangeId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val exchange = bot.peerExchanges.firstOrNull { it["id"] == exchangeId } ?: return notFound()
    val mutationId = body?.stringValue("mutationId") ?: return invalidRequest("Missing mutationId")
    val detail = exchange.toMutableMap()
    detail["state"] = "cancelled"
    detail["canStop"] = false
    detail["revision"] = "exchange_v4"
    detail["request"] = AidenDemoJson.map(
        "text" to "Summarize the changed meetings and identify scheduling conflicts."
    )
    detail["result"] = AidenDemoJson.map(
        "outcome" to "cancelled",
        "text" to "The recipient acknowledged Stop. Earlier effects may remain.",
        "truncated" to false,
        "createdAt" to now.toEpochMilli()
    )
    detail["lastStop"] = AidenDemoJson.map(
        "mutationId" to mutationId,
        "state" to "stopped",
        "at" to now.toEpochMilli()
    )
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "ok" to true,
            "mutationId" to mutationId,
            "replayed" to false,
            "exchange" to detail
        )
    )
}

internal fun AidenDemoFixtures.botPeerEvidence(botId: String, exchangeId: String, kind: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val exchange = bot.peerExchanges.firstOrNull { it["id"] == exchangeId } ?: return notFound()
    val owner = if (kind == "source") {
        (exchange["sender"] as? Map<*, *>)?.get("botId") as? String
    } else {
        (exchange["recipient"] as? Map<*, *>)?.get("botId") as? String
    } ?: botId
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "exchangeId" to exchangeId,
            "kind" to kind,
            "botId" to owner,
            "submissionId" to "20",
            "entryId" to "21",
            "title" to if (kind == "source") "Original request" else "Review result",
            "text" to "Summarize the changed meetings and identify scheduling conflicts.",
            "truncated" to false,
            "createdAt" to now.minusSeconds(600).toEpochMilli()
        )
    )
}

internal fun AidenDemoFixtures.botAllowedPayload(botId: String): Map<String, Any?>? {
    val bot = bots[botId] ?: return null
    return AidenDemoJson.map("botId" to bot.id, "entries" to bot.allowed)
}

internal fun AidenDemoFixtures.removeBotAllowed(botId: String, entryId: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    bot.allowed.removeAll { it["id"] == entryId }
    return AidenDemoReply.json(AidenDemoJson.map("botId" to bot.id, "entries" to bot.allowed))
}

internal fun AidenDemoFixtures.botCapabilityCatalogPayload(): Map<String, Any?> = AidenDemoJson.map(
    "skillsEnabled" to true,
    "revision" to "catalog_demo_1",
    "providers" to listOf(
        AidenDemoJson.map(
            "id" to "provider_demo",
            "label" to "Demo provider",
            "available" to true,
            "models" to listOf(
                AidenDemoJson.map(
                    "id" to "model_demo",
                    "label" to "Demo model",
                    "available" to true,
                    "supportsImages" to true
                )
            )
        )
    ),
    "fileScopes" to listOf(
        AidenDemoJson.map(
            "id" to "scope_full",
            "label" to "Your whole Mac",
            "available" to true,
            "kind" to "full_mac",
            "description" to "Files your signed-in Mac account can access."
        ),
        AidenDemoJson.map(
            "id" to "scope_home",
            "label" to "Its own folder",
            "available" to true,
            "kind" to "bot_home",
            "description" to "Files in this Bot's private Aiden folder."
        )
    ),
    "shellAvailable" to true,
    "connections" to listOf(
        AidenDemoJson.map("id" to "connection_mail", "label" to "Mail", "available" to true, "description" to "Read Mail."),
        AidenDemoJson.map("id" to "connection_calendar", "label" to "Calendar", "available" to true, "description" to "Read Calendar.")
    ),
    "skills" to listOf(
        AidenDemoJson.map("id" to "skill_notes", "label" to "Notes", "available" to true, "description" to "Use Notes.")
    ),
    "otherCapabilities" to listOf(
        AidenDemoJson.map("id" to "capability_web", "label" to "Web search", "available" to true, "description" to "Search the web.")
    )
)

internal fun AidenDemoFixtures.botPresetsPayload(): Map<String, Any?> {
    fun chip(pluginId: String, name: String): Map<String, Any?> =
        AidenDemoJson.map("pluginId" to pluginId, "name" to name, "iconId" to pluginId)
    val existingBot = bots[AidenDemoIds.BOT_SCOUT]?.id
    val chief = AidenDemoJson.map(
        "id" to "chief-of-staff",
        "name" to "Chief of Staff",
        "subtitle" to "Keeps your week on track",
        "avatar" to AidenDemoJson.map("version" to 1, "shape" to "hex", "color" to "periwinkle"),
        "suggestedConnections" to listOf(chip("gmail", "Gmail"), chip("google-calendar", "Google Calendar"), chip("notion", "Notion")),
        "suggestedRoutine" to AidenDemoJson.map("name" to "Morning brief", "label" to "Weekdays at 8:00 AM"),
        "version" to 1,
        "instructions" to "You help me stay on top of my week.",
        "sample" to listOf("Today: design review at 10, Priya’s draft is due at 3.")
    )
    if (existingBot != null) chief["existingBotId"] = existingBot
    return AidenDemoJson.map(
        "presets" to listOf(
            chief,
            AidenDemoJson.map(
                "id" to "meal-planner",
                "name" to "Meal Planner",
                "subtitle" to "Plans meals and shopping lists",
                "avatar" to AidenDemoJson.map("version" to 1, "shape" to "drop", "color" to "peach"),
                "suggestedConnections" to listOf(chip("notion", "Notion")),
                "suggestedRoutine" to AidenDemoJson.map("name" to "Weekly meal plan", "label" to "Every Sunday at 9:00 AM"),
                "version" to 2,
                "instructions" to "You plan meals for me for the week.",
                "sample" to listOf("Mon: lemon chicken with rice. Tue: leftovers in wraps.")
            ),
            AidenDemoJson.map(
                "id" to "inbox-helper",
                "name" to "Inbox Helper",
                "subtitle" to "Sorts email and drafts replies",
                "avatar" to AidenDemoJson.map("version" to 1, "shape" to "cloud", "color" to "sky"),
                "suggestedConnections" to listOf(chip("gmail", "Gmail"), chip("outlook-email", "Outlook")),
                "suggestedRoutine" to AidenDemoJson.map("name" to "Inbox wrap-up", "label" to "Weekdays at 5:00 PM"),
                "version" to 1,
                "instructions" to "You help me get through my email.",
                "sample" to listOf("Needs a reply (3): the landlord, Sam, the dentist.")
            ),
            AidenDemoJson.map(
                "id" to "researcher",
                "name" to "Researcher",
                "subtitle" to "Digs into topics and sums them up",
                "avatar" to AidenDemoJson.map("version" to 1, "shape" to "orb", "color" to "mint"),
                "suggestedConnections" to listOf(chip("notion", "Notion"), chip("composio", "Composio")),
                "version" to 1,
                "instructions" to "You research topics for me.",
                "sample" to listOf("Short answer: yes, heat pumps save money in mild winters.")
            )
        )
    )
}

internal fun AidenDemoFixtures.createBotFromPreset(body: JsonObject?): AidenDemoReply {
    val presetId = body?.stringValue("presetId") ?: "chief-of-staff"
    val existing = bots.values.firstOrNull { it.id == AidenDemoIds.BOT_SCOUT } ?: bots.values.firstOrNull()
    if (existing != null) {
        return AidenDemoReply.json(
            AidenDemoJson.map("created" to false, "bot" to existing.summaryPayload()),
            status = 200
        )
    }
    return invalidRequest("No Bot exists for preset $presetId")
}

internal fun AidenDemoFixtures.routineNotificationsPayload(sinceMillis: Long?): Map<String, Any?> {
    val notifications = mutableListOf<MutableMap<String, Any?>>()
    val scout = bots[AidenDemoIds.BOT_SCOUT]
    if (scout != null) {
        notifications += AidenDemoJson.map(
            "id" to "run_routine_morning_brief_latest",
            "botId" to scout.id,
            "botName" to scout.name,
            "routineId" to AidenDemoIds.ROUTINE_SCOUT_MORNING_BRIEF,
            "routineName" to "Morning brief",
            "status" to "failed",
            "finishedAt" to AidenDemoJson.ts(at(3 * 3600)),
            "preview" to "I couldn't finish this routine."
        )
    }
    val host = bots.values.firstOrNull { !it.isScout }
    if (host != null) {
        notifications += AidenDemoJson.map(
            "id" to "run_routine_${host.id}_latest",
            "botId" to host.id,
            "botName" to host.name,
            "routineId" to (host.routines.firstOrNull()?.get("id") as? String ?: "routine_demo"),
            "routineName" to (host.routineName ?: "Routine"),
            "status" to "succeeded",
            "finishedAt" to AidenDemoJson.ts(at(1800)),
            "preview" to (host.routinePreview ?: "Finished.")
        )
    }
    val filtered = notifications.filter { item ->
        if (sinceMillis == null) return@filter true
        val finished = item["finishedAt"] as? String ?: return@filter true
        val parsed = runCatching { Instant.parse(finished) }.getOrNull() ?: return@filter true
        parsed.toEpochMilli() >= sinceMillis
    }.sortedByDescending { it["finishedAt"] as? String ?: "" }
    return AidenDemoJson.map("notifications" to filtered, "now" to AidenDemoJson.ts(now))
}

internal fun AidenDemoFixtures.botRoutineSuggestionsPayload(): Map<String, Any?> = AidenDemoJson.map("suggestions" to emptyList<Any?>())

internal const val BOT_BRIEFING_ID = "bot_briefing"
internal const val BOT_DOCS_ID = "bot_docs"
internal const val BOT_BRIEFING_APPROVAL_WAIT_ID = "b1e2f3a4-5c6d-4e7f-8a9b-c2d3e4f5a6b7"
internal const val DEMO_MEMORY_FACT = "Prefers concise PR summaries"

/**
 * Rebuilds each machine's Bot roster with the richer demo cast: Scout, Triage
 * and Briefing on Studio Mac; Release and Docs on MacBook Pro. Every Bot has
 * distinct sprite colours, durable session entries, memory, routines and open
 * work so the Bots, Bot chat, Profile, Memory and Routines screens have real
 * data on both machines.
 */
internal fun AidenDemoFixtures.configureDemoBots() {
    bots.clear()
    if (isStudio) {
        val scout = demoScoutBot()
        bots[scout.id] = scout
        val triage = demoTriageBot()
        bots[triage.id] = triage
        val briefing = demoBriefingBot()
        bots[briefing.id] = briefing
    } else if (isLaptop) {
        val release = demoReleaseBot()
        bots[release.id] = release
        val docs = demoDocsBot()
        bots[docs.id] = docs
    }
    configureDemoBotPeers()
}

private fun demoBotMessageEntry(
    id: String,
    role: String,
    text: String,
    timestamp: Instant
): MutableMap<String, Any?> = AidenDemoJson.map(
    "type" to "message",
    "id" to id,
    "role" to role,
    "text" to text,
    "createdAt" to AidenDemoJson.ts(timestamp)
)

private fun demoBotMemoryUpdateEntry(
    id: String,
    text: String,
    timestamp: Instant
): MutableMap<String, Any?> = AidenDemoJson.map(
    "type" to "memory_update",
    "id" to id,
    "text" to text,
    "createdAt" to AidenDemoJson.ts(timestamp)
)

private fun AidenDemoFixtures.demoScoutBot(): AidenDemoBotState {
    val bot = AidenDemoBotState(
        id = AidenDemoIds.BOT_SCOUT,
        name = "Scout",
        purpose = "Finds the signal in a busy week",
        instructions = "Find the important signal, explain it plainly, and keep the owner in control.",
        shape = "orb",
        color = "rose",
        health = "ready",
        sessionState = "idle",
        createdAt = at(3 * 86_400),
        updatedAt = at(4 * 60),
        isRunningBot = false,
        routineName = "Morning brief",
        routinePreview = "Flagged the flaky upload test again this week",
        lastActiveAt = at(4 * 60),
        lastTurnEnd = null,
        isScout = true
    )
    bot.entries += demoBotMessageEntry(
        "entry_scout_1", "user", "Plan my week, please.", at(2 * 3600)
    )
    bot.entries += demoBotMessageEntry(
        "entry_scout_2", "assistant",
        "Here is a first pass at your week.\n\n- Monday: roadmap review\n- Wednesday: design critique\n- Friday: release notes",
        at(2 * 3600 - 20)
    )
    bot.entries += demoBotMemoryUpdateEntry(
        "entry_scout_memory_1", DEMO_MEMORY_FACT, at(2 * 3600 - 40)
    )
    if (scenario == AidenDemoScenario.BOT_UX) {
        bot.entries += uxEntries()
        bot.approval = botApprovalPayload()
    }
    bot.routines += routine(
        botId = bot.id,
        id = AidenDemoIds.ROUTINE_SCOUT_MORNING_BRIEF,
        name = "Morning brief",
        message = "Brief me on yesterday's work.",
        schedule = AidenDemoJson.map("kind" to "daily", "time" to "08:00"),
        label = "Every day at 8:00 AM",
        enabled = true,
        nextRunAt = at(-16 * 3600),
        lastRunAt = at(3 * 3600),
        lastResult = "error",
        lastError = "The calendar connection needs signing in again.",
        updatedAt = at(4 * 86_400),
        revision = "routine_revision_2"
    )
    bot.routines += routine(
        botId = bot.id,
        id = AidenDemoIds.ROUTINE_SCOUT_WEEKLY_REVIEW,
        name = "Weekly review",
        message = "Sum up the week and what is still open.",
        schedule = AidenDemoJson.map("kind" to "weekly", "days" to listOf(1), "time" to "09:00"),
        label = "Mondays at 9:00 AM",
        enabled = false,
        nextRunAt = at(-2 * 86_400),
        lastRunAt = null,
        lastResult = null,
        lastError = null,
        updatedAt = at(6 * 86_400),
        revision = "routine_revision_2"
    )
    seedMemory(
        bot,
        memoryTexts = listOf(
            "Weekly meal plan is vegetarian except Fridays.",
            DEMO_MEMORY_FACT
        ),
        userTexts = listOf("Prefers short answers with the decision first.", "Has two kids, Mia (8) and Leo (5).")
    )
    seedOpenWork(bot, running = false)
    seedWatches(bot)
    seedAllowed(bot)
    return bot
}

private fun AidenDemoFixtures.demoTriageBot(): AidenDemoBotState {
    val bot = AidenDemoBotState(
        id = AidenDemoIds.BOT_RELAY,
        name = "Triage",
        purpose = "Keeps the issue queue moving",
        instructions = "Triage incoming issues, label them clearly, and flag anything urgent.",
        shape = "hex",
        color = "sky",
        health = "ready",
        sessionState = "running",
        createdAt = at(6 * 86_400),
        updatedAt = at(30),
        isRunningBot = true,
        routineName = "Issue triage",
        routinePreview = "Labelled three new issues; one looks urgent.",
        lastActiveAt = at(30),
        lastTurnEnd = null,
        isScout = false
    )
    bot.entries += demoBotMessageEntry(
        "entry_triage_1", "user", "Triage today's new issues and flag anything urgent.", at(120)
    )
    bot.entries += demoBotMessageEntry(
        "entry_triage_2", "assistant", "On it — checking the open queue now.", at(105)
    )
    bot.entries += demoBotMemoryUpdateEntry(
        "entry_triage_memory_1", "No deploys after 5 PM", at(90)
    )
    bot.activity = AidenDemoJson.map("phase" to "reading", "startedAt" to at(30).toEpochMilli())
    val plan = activePlanPayload()
    plan["title"] = "Triage the issue queue"
    plan["from"] = "Triage"
    bot.plan = plan
    bot.routines += routine(
        botId = bot.id,
        id = AidenDemoIds.ROUTINE_RELAY_RELEASE_CHECK,
        name = "Issue triage",
        message = "Label new issues and flag anything urgent.",
        schedule = AidenDemoJson.map("kind" to "daily", "time" to "09:00"),
        label = "Every day at 9:00 AM",
        enabled = true,
        nextRunAt = at(-(24 * 3600 - 1800)),
        lastRunAt = at(1800),
        lastResult = "success",
        lastError = null,
        updatedAt = at(4 * 86_400),
        revision = "routine_revision_2"
    )
    seedMemory(
        bot,
        memoryTexts = listOf("No deploys after 5 PM", "Issue labels follow the docs style."),
        userTexts = listOf("Prefers concise status updates.")
    )
    seedOpenWork(bot, running = true)
    seedWatches(bot)
    seedAllowed(bot)
    return bot
}

private fun AidenDemoFixtures.demoBriefingBot(): AidenDemoBotState {
    val bot = AidenDemoBotState(
        id = BOT_BRIEFING_ID,
        name = "Briefing",
        purpose = "Drafts the Monday team briefing",
        instructions = "Draft a short weekly briefing and ask before sending it.",
        shape = "squircle",
        color = "lilac",
        health = "ready",
        sessionState = "idle",
        createdAt = at(8 * 86_400),
        updatedAt = at(18 * 60),
        isRunningBot = false,
        routineName = "Weekly briefing",
        routinePreview = "Draft ready for your review.",
        lastActiveAt = at(18 * 60),
        lastTurnEnd = null,
        isScout = false
    )
    bot.entries += demoBotMessageEntry(
        "entry_briefing_1", "user", "Draft this week's briefing for the team.", at(22 * 60)
    )
    bot.entries += demoBotMessageEntry(
        "entry_briefing_2", "assistant",
        "Draft is ready — it needs your OK before I send it.",
        at(20 * 60)
    )
    bot.entries += demoBotMemoryUpdateEntry(
        "entry_briefing_memory_1", "Keeps the weekly briefing under 150 words", at(19 * 60)
    )
    val approval = botApprovalPayload()
    approval["waitId"] = BOT_BRIEFING_APPROVAL_WAIT_ID
    approval["toolCallId"] = "call_briefing_1"
    approval["summary"] = "Send the weekly briefing to the team"
    val existingCard = approval["card"] as? Map<*, *>
    if (existingCard != null) {
        val card = existingCard.entries.associateTo(mutableMapOf<String, Any?>()) { entry ->
            entry.key.toString() to entry.value
        }
        card["title"] = "Review before Send briefing → team@aiden.ai"
        val existingBody = card["body"] as? Map<*, *>
        if (existingBody != null) {
            val body = existingBody.entries.associateTo(mutableMapOf<String, Any?>()) { entry ->
                entry.key.toString() to entry.value
            }
            body["text"] = "Send the weekly briefing to 12 teammates"
            card["body"] = body
        }
        card["notes"] = listOf("You’ve approved sends to this team before.")
        card["arguments"] = listOf(
            AidenDemoJson.map("key" to "to", "value" to "team@aiden.ai"),
            AidenDemoJson.map("key" to "tool", "value" to "Send email")
        )
        approval["card"] = card
    }
    bot.approval = approval
    bot.routines += routine(
        botId = bot.id,
        id = "routine_briefing_weekly",
        name = "Weekly briefing",
        message = "Draft the weekly briefing and wait for my OK.",
        schedule = AidenDemoJson.map("kind" to "weekly", "days" to listOf(1), "time" to "09:00"),
        label = "Mondays at 9:00 AM",
        enabled = true,
        nextRunAt = at(-3 * 86_400),
        lastRunAt = at(3 * 86_400),
        lastResult = "success",
        lastError = null,
        updatedAt = at(5 * 86_400),
        revision = "routine_revision_1"
    )
    seedMemory(
        bot,
        memoryTexts = listOf("Keeps the weekly briefing under 150 words"),
        userTexts = listOf("Prefers the weekly digest on Monday mornings.")
    )
    seedOpenWork(bot, running = false)
    seedWatches(bot)
    seedAllowed(bot)
    return bot
}

private fun AidenDemoFixtures.demoReleaseBot(): AidenDemoBotState {
    val bot = AidenDemoBotState(
        id = AidenDemoIds.BOT_COURIER,
        name = "Release",
        purpose = "Keeps the release on track",
        instructions = "Keeps the release on track. Chase what is late, and say when something needs a person.",
        shape = "drop",
        color = "mint",
        health = "ready",
        sessionState = "idle",
        createdAt = at(6 * 86_400),
        updatedAt = at(18 * 60),
        isRunningBot = false,
        routineName = "Release check",
        routinePreview = "Two checklist items are still open.",
        lastActiveAt = at(18 * 60),
        lastTurnEnd = null,
        isScout = false
    )
    bot.entries += demoBotMessageEntry(
        "entry_release_1", "user", "What is left before Friday? And no deploys after 5 PM.", at(25 * 60)
    )
    bot.entries += demoBotMessageEntry(
        "entry_release_2", "assistant",
        "Two checklist items are still open: the release notes and the smoke test.",
        at(24 * 60)
    )
    bot.entries += demoBotMemoryUpdateEntry(
        "entry_release_memory_1", "Release notes ship on Friday afternoons", at(23 * 60)
    )
    bot.routines += routine(
        botId = bot.id,
        id = AidenDemoIds.ROUTINE_COURIER_INBOX_SWEEP,
        name = "Release check",
        message = "Go through today's release checklist and report what is open.",
        schedule = AidenDemoJson.map("kind" to "daily", "time" to "09:00"),
        label = "Every day at 9:00 AM",
        enabled = true,
        nextRunAt = at(-(24 * 3600 - 1800)),
        lastRunAt = at(1800),
        lastResult = "success",
        lastError = null,
        updatedAt = at(4 * 86_400),
        revision = "routine_revision_2"
    )
    seedMemory(
        bot,
        memoryTexts = listOf("Release notes ship on Friday afternoons", "Release check runs at 9 AM every weekday."),
        userTexts = listOf("Prefers concise PR summaries.")
    )
    seedOpenWork(bot, running = false)
    seedWatches(bot)
    seedAllowed(bot)
    return bot
}

private fun AidenDemoFixtures.demoDocsBot(): AidenDemoBotState {
    val bot = AidenDemoBotState(
        id = BOT_DOCS_ID,
        name = "Docs",
        purpose = "Keeps the docs in step with the app",
        instructions = "Update docs after changes and flag pages that look stale.",
        shape = "cloud",
        color = "peach",
        health = "ready",
        sessionState = "idle",
        createdAt = at(5 * 86_400),
        updatedAt = at(2 * 86_400),
        isRunningBot = false,
        routineName = "Docs sweep",
        routinePreview = "Updated the API reference.",
        lastActiveAt = at(2 * 86_400),
        lastTurnEnd = null,
        isScout = false
    )
    bot.entries += demoBotMessageEntry(
        "entry_docs_1", "user", "Did the API docs change this week?", at(2 * 86_400 + 60)
    )
    bot.entries += demoBotMessageEntry(
        "entry_docs_2", "assistant",
        "Yes — three pages were updated and one needs a review.",
        at(2 * 86_400)
    )
    bot.entries += demoBotMemoryUpdateEntry(
        "entry_docs_memory_1", "Keeps docs in the release checklist", at(2 * 86_400 - 60)
    )
    bot.routines += routine(
        botId = bot.id,
        id = "routine_docs_sweep",
        name = "Docs sweep",
        message = "Check changed files for stale docs and open a review.",
        schedule = AidenDemoJson.map("kind" to "daily", "time" to "17:00"),
        label = "Every day at 5:00 PM",
        enabled = false,
        nextRunAt = at(-2 * 86_400),
        lastRunAt = at(2 * 86_400),
        lastResult = "success",
        lastError = null,
        updatedAt = at(3 * 86_400),
        revision = "routine_revision_1"
    )
    seedMemory(
        bot,
        memoryTexts = listOf("Keeps docs in the release checklist"),
        userTexts = listOf("Prefers docs changes in small pull requests.")
    )
    seedOpenWork(bot, running = false)
    seedWatches(bot)
    seedAllowed(bot)
    return bot
}

private fun AidenDemoFixtures.configureDemoBotPeers() {
    for (bot in bots.values) {
        val peer = bots.values.firstOrNull { it.id != bot.id } ?: continue
        bot.peerRoutingDescription = "Ask me to coordinate with ${peer.name} and prepare the final update."
        bot.peerPairs += AidenDemoJson.map(
            "id" to "pair_${bot.id}_${peer.id}",
            "revision" to "pair_v1",
            "peer" to AidenDemoJson.map("botId" to peer.id, "name" to peer.name),
            "approvedAt" to at(86_400).toEpochMilli()
        )
        bot.peerExchanges += AidenDemoJson.map(
            "id" to "exchange_${bot.id}_1",
            "revision" to "exchange_v3",
            "pairId" to "pair_${bot.id}_${peer.id}",
            "sender" to AidenDemoJson.map("botId" to bot.id, "name" to bot.name),
            "recipient" to AidenDemoJson.map("botId" to peer.id, "name" to peer.name),
            "direction" to "sent",
            "kind" to "request",
            "title" to "Coordinate the weekly review",
            "state" to "completed",
            "createdAt" to at(7200).toEpochMilli(),
            "updatedAt" to at(5400).toEpochMilli(),
            "expiresAt" to at(-86_400).toEpochMilli(),
            "canStop" to false,
            "returnState" to "delivered"
        )
    }
}
