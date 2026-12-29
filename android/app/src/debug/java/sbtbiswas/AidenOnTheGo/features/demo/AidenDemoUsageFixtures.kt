package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import java.time.LocalDate
import java.time.YearMonth
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter

internal fun AidenDemoFixtures.modelCatalogPayload(): Map<String, Any?> {
    val models = listOf(
        AidenDemoJson.map(
            "id" to "demo-small", "label" to "Demo Small",
            "supportsImages" to false, "thinkingLevels" to listOf("low", "medium", "high"),
            "defaultThinkingLevel" to "medium"
        ),
        AidenDemoJson.map(
            "id" to "demo-medium", "label" to "Demo Medium",
            "supportsImages" to true, "thinkingLevels" to listOf("low", "medium", "high"),
            "defaultThinkingLevel" to "medium"
        ),
        AidenDemoJson.map(
            "id" to "demo-large", "label" to "Demo Large",
            "supportsImages" to true, "thinkingLevels" to listOf("low", "medium", "high"),
            "defaultThinkingLevel" to "medium"
        )
    )
    val payload = AidenDemoJson.map(
        "providers" to listOf(
            AidenDemoJson.map("id" to "demo", "label" to "Demo", "models" to models),
            AidenDemoJson.map(
                "id" to "provider_demo",
                "label" to "Demo provider",
                "models" to listOf(
                    AidenDemoJson.map(
                        "id" to "model_demo",
                        "label" to "Demo model",
                        "supportsImages" to true,
                        "thinkingLevels" to listOf("low", "medium", "high"),
                        "defaultThinkingLevel" to "medium"
                    )
                )
            )
        ) + extraProviders,
        "defaults" to AidenDemoJson.map(
            "providerId" to "demo",
            "modelId" to "demo-medium",
            "thinkingLevel" to "medium"
        )
    )
    if (scenario == AidenDemoScenario.AGENT_SLIDER) {
        payload["agentSlider"] = AidenDemoJson.map(
            "stops" to listOf(
                AidenDemoJson.map(
                    "id" to "stop_quick", "label" to "Quick", "providerId" to "demo",
                    "modelId" to "demo-small", "modelLabel" to "Demo Small", "providerLabel" to "Demo",
                    "thinkingLevel" to "low", "availability" to "ready"
                ),
                AidenDemoJson.map(
                    "id" to "stop_balanced", "label" to "Balanced", "providerId" to "demo",
                    "modelId" to "demo-medium", "modelLabel" to "Demo Medium", "providerLabel" to "Demo",
                    "thinkingLevel" to "medium", "availability" to "ready"
                ),
                AidenDemoJson.map(
                    "id" to "stop_deep", "label" to "Deep", "providerId" to "demo",
                    "modelId" to "demo-large", "modelLabel" to "Demo Large", "providerLabel" to "Demo",
                    "thinkingLevel" to "high", "availability" to "ready"
                ),
                AidenDemoJson.map(
                    "id" to "stop_research", "label" to "Research",
                    "providerLabel" to "Other Provider", "modelLabel" to "Other Model",
                    "availability" to "not-signed-in"
                ),
                AidenDemoJson.map(
                    "id" to "stop_spare", "label" to "Spare",
                    "availability" to "unassigned"
                )
            ),
            "homeStopId" to "stop_balanced"
        )
    }
    return payload
}

internal fun AidenDemoFixtures.createProviderReceipt(body: JsonObject?): AidenDemoReply {
    val label = body?.stringValue("label")?.takeIf { it.isNotBlank() } ?: "Custom provider"
    val models = body?.arrayAt("models")?.mapNotNull { item ->
        (item as? JsonObject)?.stringValue("id")?.takeIf { it.isNotBlank() }
    }.orEmpty().ifEmpty { listOf("custom-model") }
    val index = extraProviders.size + 1
    val id = "custom:remote-demo-$index"
    extraProviders += AidenDemoJson.map(
        "id" to id,
        "label" to label,
        "models" to models.map { model ->
            AidenDemoJson.map("id" to model, "label" to model, "supportsImages" to true)
        }
    )
    return AidenDemoReply.json(
        AidenDemoJson.map("id" to id, "label" to label, "models" to models),
        status = 201
    )
}

internal fun AidenDemoFixtures.usagePayload(range: String): Map<String, Any?> {
    val scale = if (isStudio) 1.0 else 0.4
    val today = LocalDate.from(now.atZone(ZoneOffset.UTC))
    val fmt = DateTimeFormatter.ISO_LOCAL_DATE
    fun key(daysAgo: Int): String = fmt.format(today.minusDays(daysAgo.toLong()))
    data class Day(val daysAgo: Int, val hosted: Int, val local: Int, val failed: Int)
    // Dense daily history so the heatmap has a value for every day of the
    // current calendar month (and the recent ranges), with realistic variance.
    val history = (0 until 120).map { daysAgo ->
        val base = 3 + (daysAgo * 13) % 17
        val pulse = (daysAgo * 7) % 5
        val total = maxOf(4, Math.round((base + pulse) * scale).toInt())
        val local = maxOf(1, total / 3)
        val hosted = total - local
        Day(daysAgo, hosted, local, if (daysAgo % 11 == 0) 1 else 0)
    }
    val spanDays = when (range) {
        "7d" -> 7
        "30d" -> 30
        "90d" -> 90
        "1y" -> 365
        "month" -> today.dayOfMonth
        else -> 120
    }
    val span = if (range == "all") 120 else spanDays
    val inRange = history.filter { it.daysAgo < span }.sortedByDescending { it.daysAgo }
    fun tokens(hosted: Int): Map<String, Any?> {
        val input = 1_800 * hosted
        val output = 420 * hosted
        val cacheRead = 900 * hosted
        val cacheWrite = 120 * hosted
        return AidenDemoJson.map(
            "input" to input,
            "output" to output,
            "cacheRead" to cacheRead,
            "cacheWrite" to cacheWrite,
            "cacheWrite1h" to 0,
            "reasoning" to 60 * hosted,
            "total" to input + output + cacheRead + cacheWrite
        )
    }
    val costPerRequest = 0.0125
    val days = inRange.map { day ->
        AidenDemoJson.map(
            "date" to key(day.daysAgo),
            "requests" to day.hosted + day.local,
            "reportedTokenRequests" to day.hosted,
            "unmeteredRequests" to day.local,
            "tokens" to tokens(day.hosted),
            "hostedCostUsd" to day.hosted * costPerRequest
        )
    }
    val hosted = inRange.sumOf { it.hosted }
    val local = inRange.sumOf { it.local }
    val failed = inRange.sumOf { it.failed }
    val cost = hosted * costPerRequest
    val active = inRange.map { it.daysAgo }.toSet()
    var longest = 0
    var run = 0
    var previous: Int? = null
    for (daysAgo in active.sortedDescending()) {
        run = if (previous == daysAgo + 1) run + 1 else 1
        longest = maxOf(longest, run)
        previous = daysAgo
    }
    var current = 0
    var cursor: Int? = when {
        active.contains(0) -> 0
        active.contains(1) -> 1
        else -> null
    }
    while (cursor != null && active.contains(cursor)) {
        current++
        cursor += 1
    }
    fun hostedModel(id: String, label: String, requests: Int): Map<String, Any?> = AidenDemoJson.map(
        "providerId" to "provider_demo",
        "providerLabel" to "Demo Cloud",
        "modelId" to id,
        "modelLabel" to label,
        "local" to false,
        "requests" to requests,
        "reportedTokenRequests" to requests,
        "unmeteredRequests" to 0,
        "tokens" to tokens(requests),
        "hostedCostUsd" to requests * costPerRequest
    )
    val fast = maxOf(1, hosted / 4)
    val mini = maxOf(1, hosted / 5)
    val large = maxOf(1, hosted - fast - mini)
    val models = buildList {
        add(hostedModel("model_demo", "Demo Large", large))
        add(hostedModel("model_demo_fast", "Demo Fast", fast))
        add(hostedModel("model_demo_mini", "Demo Mini", mini))
        if (local > 0) add(
            AidenDemoJson.map(
                "providerId" to "provider_local",
                "providerLabel" to "This Mac",
                "modelId" to "model_local",
                "modelLabel" to "Demo Local",
                "local" to true,
                "requests" to local,
                "reportedTokenRequests" to 0,
                "unmeteredRequests" to local,
                "tokens" to tokens(0),
                "hostedCostUsd" to 0.0
            )
        )
    }.filter { (it["requests"] as? Int ?: 0) > 0 }
        .sortedByDescending { it["requests"] as? Int ?: 0 }
    return AidenDemoJson.map(
        "range" to range,
        "startDate" to key(span - 1),
        "endDate" to key(0),
        "totals" to AidenDemoJson.map(
            "requests" to hosted + local,
            "completedRequests" to hosted + local - failed,
            "failedRequests" to failed,
            "cancelledRequests" to 0,
            "reportedTokenRequests" to hosted,
            "unmeteredRequests" to local,
            "localRequests" to local,
            "costedRequests" to hosted,
            "unpricedHostedRequests" to 0,
            "hostedCostUsd" to cost,
            "activeDays" to active.size,
            "currentStreak" to current,
            "longestStreak" to longest,
            "tokens" to tokens(hosted)
        ),
        "days" to days,
        "models" to models
    )
}

internal fun AidenDemoFixtures.botSpendingPayload(): Map<String, Any?> {
    val today = LocalDate.from(now.atZone(ZoneOffset.UTC))
    val monthStart = YearMonth.from(today).atDay(1).atStartOfDay(ZoneOffset.UTC).toInstant()
    val monthEnd = YearMonth.from(today).plusMonths(1).atDay(1).atStartOfDay(ZoneOffset.UTC).toInstant()
    val monthUsage = usagePayload("month")
    val totals = monthUsage["totals"] as? Map<*, *>
    val monthCost = (totals?.get("hostedCostUsd") as? Number)?.toDouble() ?: 20.0
    val orderedBots = bots.values.sortedByDescending { it.isRunningBot }
    if (orderedBots.isEmpty()) {
        return AidenDemoJson.map("periodStart" to AidenDemoJson.ts(monthStart), "bots" to emptyList<Any?>())
    }
    val fractions = when (orderedBots.size) {
        1 -> listOf(0.75)
        2 -> listOf(0.6, 0.25)
        else -> {
            val remaining = 0.35 / (orderedBots.size - 1)
            listOf(0.55) + List(orderedBots.size - 1) { remaining }
        }
    }
    fun share(fraction: Double): Double {
        val raw = monthCost * fraction
        val wholeCents = Math.floor(raw * 100.0) / 100.0
        return if (wholeCents > 0) wholeCents else maxOf(0.01, raw)
    }
    val rows = orderedBots.mapIndexed { index, bot ->
        val spent = share(fractions.getOrElse(index) { 0.05 })
        val limit = if (index == 0) maxOf(1.0, Math.ceil(spent / 0.8)) else null
        AidenDemoJson.map(
            "botId" to bot.id,
            "spentUsd" to spent,
            "periodStart" to AidenDemoJson.ts(monthStart),
            "periodEnd" to AidenDemoJson.ts(monthEnd),
            "limitUsd" to (limit ?: JsonNull)
        )
    }
    return AidenDemoJson.map(
        "periodStart" to AidenDemoJson.ts(monthStart),
        "bots" to rows
    )
}

internal fun AidenDemoFixtures.keepAwakePayload(): Map<String, Any?> = AidenDemoJson.map(
    "revision" to "keep_awake_revision_$keepAwakeRevision",
    "supported" to true,
    "enabled" to keepAwakeEnabled,
    "active" to keepAwakeEnabled
)

internal fun AidenDemoFixtures.updateKeepAwake(body: JsonObject?): Map<String, Any?> {
    body?.booleanValue("enabled")?.let { enabled ->
        if (enabled != keepAwakeEnabled) {
            keepAwakeEnabled = enabled
            keepAwakeRevision += 1
        }
    }
    return keepAwakePayload()
}

internal fun AidenDemoFixtures.memorySettingsPayload(): Map<String, Any?> = AidenDemoJson.map(
    "enabled" to memoryEnabled,
    "revision" to "memory_settings_revision_$memoryRevision"
)

internal fun AidenDemoFixtures.updateMemorySettings(body: JsonObject?): Map<String, Any?> {
    body?.booleanValue("enabled")?.let { enabled ->
        if (enabled != memoryEnabled) {
            memoryEnabled = enabled
            memoryRevision += 1
        }
    }
    return memorySettingsPayload()
}
