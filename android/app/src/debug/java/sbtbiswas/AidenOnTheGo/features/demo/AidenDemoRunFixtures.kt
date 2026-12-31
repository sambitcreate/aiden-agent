package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject

internal fun AidenDemoFixtures.promptChatFor(chatId: String): Pair<String, String?>? {
    val row = rowById(chatId) ?: return null
    if (chatId in answeredPromptChatIds) return null
    return when {
        chatId == AidenDemoIds.CHAT_STUDIO_1 || row.pattern == 0 ->
            AidenDemoIds.INBOX_APPROVAL_RUN to "approval"
        chatId == AidenDemoIds.CHAT_STUDIO_3 || row.pattern == 2 ->
            AidenDemoIds.INBOX_QUESTION_RUN to "question"
        else -> null
    }
}

internal fun AidenDemoFixtures.currentRunEvents(chatId: String): List<Map<String, Any?>>? {
    val prompt = promptChatFor(chatId) ?: return null
    val (runId, kind) = prompt
    val stamp = AidenDemoJson.ts(now)
    val started = AidenDemoJson.map(
        "protocolVersion" to 1,
        "streamId" to runId,
        "sequence" to 1,
        "timestamp" to stamp,
        "type" to "run.started",
        "terminal" to false,
        "payload" to AidenDemoJson.map("runId" to runId, "chatId" to chatId, "origin" to "remote")
    )
    val status = AidenDemoJson.map(
        "protocolVersion" to 1,
        "streamId" to runId,
        "sequence" to 2,
        "timestamp" to stamp,
        "type" to "status",
        "terminal" to false,
        "payload" to AidenDemoJson.map("state" to "running")
    )
    val promptEvent = if (kind == "approval") {
        AidenDemoJson.map(
            "protocolVersion" to 1,
            "streamId" to runId,
            "sequence" to 3,
            "timestamp" to stamp,
            "type" to "approval_required",
            "terminal" to false,
            "payload" to inboxApprovalPayload()
        )
    } else {
        AidenDemoJson.map(
            "protocolVersion" to 1,
            "streamId" to runId,
            "sequence" to 3,
            "timestamp" to stamp,
            "type" to "question_required",
            "terminal" to false,
            "payload" to inboxQuestionPayload()
        )
    }
    return listOf(started, status, promptEvent)
}

internal fun AidenDemoFixtures.currentRunPrompt(chatId: String): Map<String, Any?> {
    val prompt = promptChatFor(chatId)
    if (prompt == null) {
        return AidenDemoJson.map(
            "protocolVersion" to 1,
            "chatId" to chatId,
            "runId" to JsonNull,
            "state" to JsonNull,
            "approvals" to emptyList<Any?>(),
            "questions" to emptyList<Any?>()
        )
    }
    val (runId, kind) = prompt
    val approvals = if (kind == "approval") listOf(inboxApprovalPayload()) else emptyList()
    val questions = if (kind == "question") listOf(inboxQuestionPayload()) else emptyList()
    return AidenDemoJson.map(
        "protocolVersion" to 1,
        "chatId" to chatId,
        "runId" to runId,
        "state" to if (kind == "approval") "needs_approval" else "needs_input",
        "approvals" to approvals,
        "questions" to questions
    )
}

internal fun AidenDemoFixtures.inboxApprovalPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
    "approvalId" to AidenDemoIds.INBOX_APPROVAL_ID,
    "summary" to "npm run test:remote",
    "toolCallId" to "call_inbox_chat_studio_1",
    "toolName" to "run_command",
    "canAllow" to true,
    "scopes" to listOf("once", "always"),
    "card" to AidenDemoJson.map(
        "kind" to "mac",
        "mac" to "shell",
        "title" to "Run on your Mac?",
        "arguments" to listOf(AidenDemoJson.map("key" to "tool", "value" to "Run command")),
        "body" to AidenDemoJson.map("format" to "command", "text" to "npm run test:remote"),
        "explanation" to "Run the remote test suite before merging",
        "tags" to listOf(
            AidenDemoJson.map("label" to "Tests", "tone" to "calm"),
            AidenDemoJson.map("label" to "Runs a command", "tone" to "calm")
        ),
        "buttons" to listOf(
            AidenDemoJson.map("label" to "Deny", "decision" to "deny", "answered" to "Denied"),
            AidenDemoJson.map("label" to "Allow once", "decision" to "allow", "answered" to "Allowed once"),
            AidenDemoJson.map(
                "label" to "Allow in this workspace",
                "decision" to "allow",
                "scope" to "always",
                "answered" to "Always allowed in this workspace"
            )
        )
    )
)

internal fun AidenDemoFixtures.inboxQuestionPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
    "promptId" to AidenDemoIds.INBOX_QUESTION_PROMPT_ID,
    "toolCallId" to "call_inbox_chat_studio_3",
    "questions" to listOf(
        AidenDemoJson.map(
            "question" to "Window or aisle for Sunday’s return flight?",
            "header" to "Seat",
            "multiSelect" to false,
            "options" to listOf(
                AidenDemoJson.map("label" to "Window", "description" to "A window seat"),
                AidenDemoJson.map("label" to "Aisle", "description" to "An aisle seat"),
                AidenDemoJson.map("label" to "Either", "description" to "Whichever is free")
            )
        )
    )
)

internal fun AidenDemoFixtures.respondRunApproval(runId: String, approvalId: String, body: JsonObject?): AidenDemoReply {
    val chatId = rows.firstOrNull { row ->
        val prompt = promptChatFor(row.id) ?: return@firstOrNull false
        prompt.first == runId
    }?.id
    if (chatId == null || approvalId != AidenDemoIds.INBOX_APPROVAL_ID) {
        return AidenDemoReply.json(errorEnvelope("approval_already_resolved", "That approval is no longer waiting.", "request_approval", false), status = 409)
    }
    val decision = body?.stringValue("decision") ?: "deny"
    answeredRunApprovals += approvalId
    answeredPromptChatIds += chatId
    val payload = AidenDemoJson.map(
        "runId" to runId,
        "approvalId" to approvalId,
        "decision" to if (decision == "allow") "allow" else "deny",
        "resolvedAt" to AidenDemoJson.ts(now)
    )
    body?.stringValue("scope")?.takeIf { decision == "allow" }?.let { payload["scope"] = it }
    return AidenDemoReply.json(payload)
}

internal fun AidenDemoFixtures.respondRunQuestion(runId: String, promptId: String, body: JsonObject?): AidenDemoReply {
    val chatId = rows.firstOrNull { row ->
        val prompt = promptChatFor(row.id) ?: return@firstOrNull false
        prompt.first == runId
    }?.id
    if (chatId == null || promptId != AidenDemoIds.INBOX_QUESTION_PROMPT_ID) {
        return AidenDemoReply.json(errorEnvelope("question_already_resolved", "That question is no longer waiting.", "request_question", false), status = 409)
    }
    answeredRunQuestions += promptId
    answeredPromptChatIds += chatId
    val cancelled = body?.booleanValue("cancelled") == true
    val outcome = if (cancelled) "dismissed" else "answered"
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "runId" to runId,
            "promptId" to promptId,
            "outcome" to outcome,
            "resolvedAt" to AidenDemoJson.ts(now)
        )
    )
}

internal fun AidenDemoFixtures.cancelRun(runId: String, chatId: String): Map<String, Any?> = AidenDemoJson.map(
    "runId" to runId,
    "chatId" to chatId,
    "state" to "cancelled",
    "cancelRequested" to true
)

internal fun AidenDemoFixtures.startTurn(chatId: String, body: JsonObject?): AidenDemoReply {
    if (chatPayload(chatId) == null) return notFound()
    val text = body?.stringValue("text")?.takeIf { it.isNotBlank() } ?: return invalidRequest("Missing text")
    val providerId = body.stringValue("providerId")
    val modelId = body.stringValue("modelId")
    val thinkingLevel = body.stringValue("thinkingLevel")
    val saveSelection = body.booleanValue("saveSelection") == true
    val turn = AidenDemoTurn(
        number = turnCounter++,
        chatId = chatId,
        text = text,
        providerId = providerId,
        modelId = modelId,
        thinkingLevel = thinkingLevel,
        savesSelection = saveSelection,
        at = now.plusSeconds(turnCounter.toLong())
    )
    turnsByStream[turn.streamId] = turn
    turnsByChat.getOrPut(chatId) { mutableListOf() } += turn
    val messages = extraMessages.getOrPut(chatId) { mutableListOf() }
    messages += AidenDemoJson.map(
        "id" to turn.userMessageId,
        "role" to "user",
        "text" to text,
        "createdAt" to AidenDemoJson.ts(turn.at)
    )
    messages += AidenDemoJson.map(
        "id" to turn.replyMessageId,
        "role" to "assistant",
        "text" to replyText(modelId, thinkingLevel),
        "createdAt" to AidenDemoJson.ts(turn.at.plusSeconds(1))
    )
    chatRevisions[chatId] = (chatRevisions[chatId] ?: 1) + 1
    updateChatSelectionAfterTurn(chatId, turn)
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "turnId" to turn.turnId,
            "streamId" to turn.streamId,
            "status" to "running",
            "message" to AidenDemoJson.map(
                "id" to turn.userMessageId,
                "role" to "user",
                "text" to text,
                "createdAt" to AidenDemoJson.ts(turn.at)
            )
        ),
        status = 202
    )
}

internal fun AidenDemoFixtures.updateChatSelectionAfterTurn(chatId: String, turn: AidenDemoTurn) {
    if (scenario != AidenDemoScenario.AGENT_SLIDER) return
    val existing = chatSelections[chatId]
    var providerId = existing?.providerId ?: if (chatId == AidenDemoIds.CHAT_DEMO_NEW) null else "demo"
    var modelId = existing?.modelId ?: if (chatId == AidenDemoIds.CHAT_DEMO_NEW) null else "demo-medium"
    var level = existing?.thinkingLevel ?: if (chatId == AidenDemoIds.CHAT_DEMO_NEW) null else "medium"
    if (turn.savesSelection && turn.providerId != null && turn.modelId != null) {
        providerId = turn.providerId
        modelId = turn.modelId
        level = turn.thinkingLevel
    } else if (turn.modelId != null) {
        if (turn.modelId != modelId || turn.providerId != providerId) level = null
        providerId = turn.providerId ?: providerId
        modelId = turn.modelId
    }
    chatSelections[chatId] = AidenDemoChatSelection(providerId, modelId, level)
}

internal fun AidenDemoFixtures.replyText(modelId: String?, thinkingLevel: String?): String {
    if (scenario != AidenDemoScenario.AGENT_SLIDER) {
        return "Here is the result.\n\n- I checked the request\n- The next step is ready\n\nLet me know if you want the full detail."
    }
    val stops = listOf(
        Triple("demo-small", "low", "Quick"),
        Triple("demo-medium", "medium", "Balanced"),
        Triple("demo-large", "high", "Deep")
    )
    val stop = stops.firstOrNull { it.first == modelId && it.second == thinkingLevel }
    return if (stop != null) "Answered on the ${stop.third} stop." else "Answered off the slider."
}

internal fun AidenDemoFixtures.streamEventsPayload(streamId: String): List<Map<String, Any?>>? {
    val turn = turnsByStream[streamId] ?: return null
    val stamp = AidenDemoJson.ts(turn.at)
    val reply = replyText(turn.modelId, turn.thinkingLevel)
    return listOf(
        AidenDemoJson.map(
            "protocolVersion" to 1,
            "streamId" to streamId,
            "sequence" to 1,
            "timestamp" to stamp,
            "type" to "snapshot",
            "terminal" to false,
            "payload" to AidenDemoJson.map(
                "chatId" to turn.chatId,
                "turnId" to turn.turnId,
                "nextSequence" to 2
            )
        ),
        AidenDemoJson.map(
            "protocolVersion" to 1,
            "streamId" to streamId,
            "sequence" to 2,
            "timestamp" to stamp,
            "type" to "status",
            "terminal" to false,
            "payload" to AidenDemoJson.map("state" to "running")
        ),
        AidenDemoJson.map(
            "protocolVersion" to 1,
            "streamId" to streamId,
            "sequence" to 3,
            "timestamp" to stamp,
            "type" to "text_delta",
            "terminal" to false,
            "payload" to AidenDemoJson.map("text" to reply)
        ),
        AidenDemoJson.map(
            "protocolVersion" to 1,
            "streamId" to streamId,
            "sequence" to 4,
            "timestamp" to stamp,
            "type" to "done",
            "terminal" to true,
            "payload" to AidenDemoJson.map("messageId" to turn.replyMessageId)
        )
    )
}

internal fun AidenDemoFixtures.streamStatusPayload(streamId: String): Map<String, Any?>? {
    val turn = turnsByStream[streamId] ?: return null
    return AidenDemoJson.map(
        "streamId" to streamId,
        "chatId" to turn.chatId,
        "turnId" to turn.turnId,
        "state" to "done",
        "lastSequence" to 4,
        "updatedAt" to AidenDemoJson.ts(turn.at)
    )
}

internal fun AidenDemoFixtures.streamApprovalPayload(streamId: String): Map<String, Any?>? {
    val turn = turnsByStream[streamId] ?: return null
    val approval = AidenDemoJson.map(
        "approvalId" to "approval_${turn.number}",
        "streamId" to streamId,
        "chatId" to turn.chatId,
        "summary" to "Run command: npm run test:remote",
        "toolCallId" to "call_${turn.number}",
        "toolName" to "run_command",
        "expiresAt" to AidenDemoJson.ts(now.plusSeconds(300)),
        "canAllow" to true,
        "scopes" to listOf("once", "chat")
    )
    return AidenDemoJson.map("approval" to approval)
}

internal fun AidenDemoFixtures.streamQuestionPayload(streamId: String): Map<String, Any?>? {
    val turn = turnsByStream[streamId] ?: return null
    val question = AidenDemoJson.map(
        "promptId" to "prompt_${turn.number}",
        "streamId" to streamId,
        "chatId" to turn.chatId,
        "toolCallId" to "call_q_${turn.number}",
        "questions" to listOf(
            AidenDemoJson.map(
                "question" to "Which stop should the next turn use?",
                "header" to "Stop",
                "multiSelect" to false,
                "options" to listOf(
                    AidenDemoJson.map("label" to "Quick", "description" to "Fast answers"),
                    AidenDemoJson.map("label" to "Balanced", "description" to "The home stop"),
                    AidenDemoJson.map("label" to "Deep", "description" to "More reasoning")
                )
            )
        ),
        "expiresAt" to AidenDemoJson.ts(now.plusSeconds(300))
    )
    return AidenDemoJson.map("question" to question)
}

internal fun AidenDemoFixtures.respondApproval(approvalId: String, body: JsonObject?): Map<String, Any?> = AidenDemoJson.map(
    "approvalId" to approvalId,
    "decision" to (body?.stringValue("decision") ?: "deny"),
    "resolvedAt" to AidenDemoJson.ts(now)
).let { payload ->
    body?.stringValue("scope")?.let { payload["scope"] = it }
    payload
}
