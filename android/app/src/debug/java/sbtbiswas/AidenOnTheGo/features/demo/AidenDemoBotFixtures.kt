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
