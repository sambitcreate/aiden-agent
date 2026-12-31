package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonObject

internal fun AidenDemoFixtures.respondRoutineProposal(botId: String, proposalId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val decision = body?.stringValue("decision") ?: "accept"
    val accepted = decision == "accept"
    val entry = bot.entries.firstOrNull { it["type"] == "routine_proposal" && it["proposalId"] == proposalId }
    if (entry != null) {
        entry["status"] = if (accepted) "accepted" else "dismissed"
        if (accepted) entry["routineId"] = "routine_demo_meal_plan" else entry.remove("routineId")
    }
    return AidenDemoReply.json(
        AidenDemoJson.map("status" to if (accepted) "accepted" else "dismissed").also {
            if (accepted) it["routineId"] = "routine_demo_meal_plan"
        }
    )
}

internal fun AidenDemoFixtures.respondBotApproval(waitId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots.values.firstOrNull { it.approval?.get("waitId") == waitId }
        ?: return AidenDemoReply.json(
            errorEnvelope("approval_resolved", "That approval is no longer waiting.", "request_bot_approval", false),
            status = 409
        )
    bot.approval = null
    if (bot.isRunningBot) bot.plan = null
    val decision = body?.stringValue("decision") ?: "deny"
    val payload = AidenDemoJson.map(
        "approvalId" to waitId,
        "decision" to if (decision == "allow") "allow" else "deny",
        "resolvedAt" to AidenDemoJson.ts(now)
    )
    body?.stringValue("scope")?.let { payload["scope"] = it }
    return AidenDemoReply.json(payload)
}

internal fun AidenDemoFixtures.respondBotHandoff(botId: String, waitId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    if (bot.handoff?.get("waitId") == waitId) bot.handoff = null
    return AidenDemoReply.json(AidenDemoJson.map("waitId" to waitId))
}

internal fun AidenDemoFixtures.respondBotPlan(botId: String, planId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val plan = bot.plan
    if (plan == null || plan["planId"] != planId) {
        return AidenDemoReply.json(
            errorEnvelope("plan_expired", "That plan is no longer active.", "request_bot_plan", false),
            status = 409
        )
    }
    val decision = body?.stringValue("decision") ?: "approve"
    val nextStatus = when (decision) {
        "approve" -> "active"
        "stop" -> "stopped"
        else -> "finished"
    }
    plan["status"] = nextStatus
    return AidenDemoReply.json(AidenDemoJson.map("planId" to planId, "status" to nextStatus))
}

internal fun AidenDemoFixtures.respondBotAnswerQuestion(botId: String, waitId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    if (bot.question?.get("waitId") == waitId) bot.question = null
    if (body == null) return invalidRequest("Missing answer")
    return AidenDemoReply.json(AidenDemoJson.map("waitId" to waitId))
}

internal fun AidenDemoFixtures.botSessionControl(botId: String, action: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    when (action) {
        "pause" -> {
            bot.paused = true
            bot.sessionState = "paused"
        }
        "resume" -> {
            bot.paused = false
            bot.sessionState = "idle"
            bot.seq += 1
        }
        "stop" -> {
            bot.paused = false
            bot.sessionState = "idle"
            bot.partial = null
            bot.activity = null
            bot.seq += 1
        }
        "dismiss" -> {
            bot.seq += 1
        }
    }
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "state" to bot.displayedState,
            "interrupted" to (bot.displayedState == "interrupted")
        )
    )
}

internal fun AidenDemoFixtures.sendBotMessage(botId: String, body: JsonObject?, idempotencyKey: String?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val text = body?.stringValue("text")?.trim()?.takeIf { it.isNotBlank() } ?: return invalidRequest("Missing text")
    if (bot.paused) {
        return AidenDemoReply.json(
            errorEnvelope("bot_paused", "This Bot is paused. Resume it first.", "request_bot_send", false),
            status = 409
        )
    }
    val submissionId = (idempotencyKey ?: AidenDemoContent.generatedUuid("submission-${bot.messageCounter}")).take(64)
    val nowIso = AidenDemoJson.ts(now)
    val userEntryId = "entry_${bot.messageCounter}"
    bot.entries += AidenDemoJson.map(
        "type" to "message",
        "id" to userEntryId,
        "role" to "user",
        "text" to text,
        "createdAt" to nowIso,
        "submissionId" to submissionId
    )
    bot.messageCounter += 1
    bot.entries += AidenDemoJson.map(
        "type" to "message",
        "id" to "entry_${bot.messageCounter}",
        "role" to "assistant",
        "text" to "Got it — I'll take care of \"${text.take(80)}\".",
        "createdAt" to nowIso
    )
    bot.messageCounter += 1
    bot.seq += 2
    bot.sessionState = "idle"
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "submissionId" to submissionId,
            "deduped" to false,
            "state" to bot.displayedState,
            "interrupted" to (bot.displayedState == "interrupted")
        )
    )
}

internal fun AidenDemoFixtures.updateBotIdentity(botId: String, body: JsonObject?): AidenDemoReply? {
    val bot = bots[botId] ?: return null
    body?.stringValue("name")?.takeIf { it.isNotBlank() }?.let { bot.name = it }
    body?.stringValue("purpose")?.let { bot.purpose = it }
    body?.stringValue("instructions")?.let { bot.instructions = it }
    body?.objectAt("avatar")?.let { avatar ->
        val semantic = avatar.objectAt("semantic")
        if (semantic != null) {
            semantic.stringValue("shape")?.let { }
            semantic.stringValue("color")?.let { }
        }
    }
    val current = bot.revision
    bot.revision = current + 1
    return AidenDemoReply.json(bot.detailPayload(scenario))
}

internal fun AidenDemoFixtures.setBotRoutineModel(botId: String, routineId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val mutationId = body?.stringValue("mutationId") ?: return invalidRequest("Missing mutationId")
    val selection = body.objectAt("selection") ?: AidenDemoJson.map("mode" to "inherit")
    val settings = AidenDemoJson.map(
        "botId" to botId,
        "routineId" to routineId,
        "revision" to "model_settings_${now.toEpochMilli()}",
        "selection" to selection,
        "updatedAt" to now.toEpochMilli(),
        "lastMutationId" to mutationId
    )
    bot.routineModels[routineId] = settings
    return AidenDemoReply.json(
        AidenDemoJson.map(
            "ok" to true,
            "settings" to settings,
            "mutationId" to mutationId,
            "replayed" to false
        )
    )
}

internal fun AidenDemoFixtures.botRoutineModelSettings(botId: String, routineId: String): Map<String, Any?>? {
    val bot = bots[botId] ?: return null
    bot.routineModels[routineId]?.let { return it }
    return AidenDemoJson.map(
        "botId" to botId,
        "routineId" to routineId,
        "revision" to "model_settings_1",
        "selection" to AidenDemoJson.map("mode" to "inherit"),
        "updatedAt" to now.toEpochMilli()
    )
}

internal fun AidenDemoFixtures.botRoutineModelCatalog(): Map<String, Any?> = AidenDemoJson.map(
    "revision" to "catalog_1",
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
                    "supportsImages" to true,
                    "thinkingLevels" to listOf("low", "medium", "high")
                )
            )
        )
    )
)

internal fun AidenDemoFixtures.botRoutineModelRuns(): List<Map<String, Any?>> = listOf(
    AidenDemoJson.map(
        "runId" to "routine:scheduled:demo",
        "submissionId" to "9007199254740993",
        "admittedAt" to now.minusSeconds(3600).toEpochMilli(),
        "startedAt" to now.minusSeconds(3600).toEpochMilli(),
        "triggerKind" to "scheduled",
        "model" to AidenDemoJson.map(
            "chosen" to AidenDemoJson.map(
                "providerId" to "provider_demo",
                "modelId" to "model_demo",
                "thinkingLevel" to "medium"
            ),
            "actual" to AidenDemoJson.map(
                "providerId" to "provider_demo",
                "modelId" to "model_demo",
                "thinkingLevel" to "medium"
            ),
            "providerLabel" to "Demo provider",
            "modelLabel" to "Demo model",
            "chosenProviderLabel" to "Demo provider",
            "chosenModelLabel" to "Demo model"
        )
    )
)

internal fun AidenDemoFixtures.botRoutineResumeStatus(): Map<String, Any?> = AidenDemoJson.map(
    "requiresUnknownCostAcknowledgement" to false
)

internal fun AidenDemoFixtures.respondBotSettingsChange(botId: String, changeId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val decision = body?.stringValue("decision") ?: "dismiss"
    val status = when (decision) {
        "apply" -> "applied"
        "undo" -> "restored"
        else -> "dismissed"
    }
    bot.entries.firstOrNull { it["changeId"] == changeId }?.let { entry ->
        entry["status"] = status
    }
    return AidenDemoReply.json(AidenDemoJson.map("changeId" to changeId, "status" to status))
}

internal fun AidenDemoFixtures.respondBotSkillProposal(botId: String, proposalId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val decision = body?.stringValue("decision") ?: "dismiss"
    val status = if (decision == "add") "added" else "dismissed"
    bot.entries.firstOrNull { it["proposalId"] == proposalId }?.let { entry ->
        entry["status"] = status
    }
    return AidenDemoReply.json(AidenDemoJson.map("proposalId" to proposalId, "status" to status))
}

internal fun AidenDemoFixtures.respondBotLesson(botId: String, lessonId: String, body: JsonObject?): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    val decision = body?.stringValue("decision") ?: "dismiss"
    val status = if (decision == "keep") "active" else "dismissed"
    bot.entries.firstOrNull { it["lessonId"] == lessonId }?.let { entry ->
        entry["status"] = status
    }
    return AidenDemoReply.json(AidenDemoJson.map("lessonId" to lessonId, "status" to status))
}

internal fun AidenDemoFixtures.removeBotLessonResponse(botId: String, lessonId: String): AidenDemoReply {
    val bot = bots[botId] ?: return notFound()
    bot.entries.firstOrNull { it["lessonId"] == lessonId }?.let { it["status"] = "retired" }
    return AidenDemoReply.json(AidenDemoJson.map("lessonId" to lessonId, "status" to "retired"))
}

internal fun AidenDemoFixtures.undoBotLearningResponse(changeId: String): Map<String, Any?> = AidenDemoJson.map(
    "changeId" to changeId,
    "undone" to true
)
