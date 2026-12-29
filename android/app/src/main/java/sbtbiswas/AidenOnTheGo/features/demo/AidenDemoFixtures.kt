package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonPrimitive
import java.security.MessageDigest
import java.time.Instant
import java.time.LocalDate
import java.time.YearMonth
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.util.Base64
import java.util.Locale

internal data class AidenDemoReply(
    val status: Int,
    val body: String = "",
    val contentType: String = "application/json",
    val headers: Map<String, String> = emptyMap()
) {
    companion object {
        fun json(value: Any?, status: Int = 200): AidenDemoReply =
            AidenDemoReply(status = status, body = AidenDemoJson.text(value))

        fun html(value: String, status: Int = 200): AidenDemoReply =
            AidenDemoReply(status = status, body = value, contentType = "text/html; charset=utf-8")

        fun empty(status: Int = 204): AidenDemoReply = AidenDemoReply(status = status)
    }
}

internal object AidenDemoJson {
    private val timestampFormat: DateTimeFormatter =
        DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.US).withZone(ZoneOffset.UTC)

    fun ts(instant: Instant): String = timestampFormat.format(instant)

    fun encode(value: Any?): JsonElement = when (value) {
        null -> JsonNull
        is JsonElement -> value
        is String -> JsonPrimitive(value)
        is Boolean -> JsonPrimitive(value)
        is Number -> JsonPrimitive(value)
        is Instant -> JsonPrimitive(ts(value))
        is Map<*, *> -> buildJsonObject {
            for ((key, item) in value) {
                if (key != null && item != null) put(key.toString(), encode(item))
            }
        }
        is Iterable<*> -> buildJsonArray { for (item in value) add(encode(item)) }
        is Array<*> -> buildJsonArray { for (item in value) add(encode(item)) }
        else -> JsonPrimitive(value.toString())
    }

    fun text(value: Any?): String = encode(value).toString()

    fun map(vararg pairs: Pair<String, Any?>): MutableMap<String, Any?> = linkedMapOf(*pairs)

}

internal fun JsonElement?.stringContent(): String? =
    (this as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull

internal fun JsonObject.stringValue(key: String): String? =
    (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.content

internal fun JsonObject.booleanValue(key: String): Boolean? =
    (this[key] as? JsonPrimitive)?.takeIf { !it.isString && it !is JsonNull }?.booleanOrNull

internal fun JsonObject.intValue(key: String): Int? =
    (this[key] as? JsonPrimitive)?.takeIf { !it.isString && it !is JsonNull }?.intOrNull

internal fun JsonObject.objectAt(key: String): JsonObject? = this[key] as? JsonObject
internal fun JsonObject.arrayAt(key: String): JsonArray? = this[key] as? JsonArray

internal object AidenDemoContent {
    const val APP_VERSION = "0.30.0"

    val baseCapabilities: List<String> = listOf(
        "server:read", "chat:read", "chat:write", "approval:respond",
        "workspace:read", "workspace:browse", "workspace:manage",
        "files:read", "files:write", "git:read", "git:write",
        "schedule:read", "schedule:write", "bot:read", "bot:write",
        "tasks:read", "agents:read", "questions:respond", "skills:invoke",
        "app-controls:read", "app-controls:respond"
    )

    val optInCapabilities: List<String> = listOf(
        "runs:observe", "runs:control", "simulators:mobile",
        "bot:cards", "bot:messaging", "bot:activity", "bot:handoffs",
        "bot:handoff-notes", "bot:handoff-on-mac", "bot:allowed", "bot:plans",
        "bot:access-requests", "approval:cards", "approvals:settings",
        "bot:settings-changes", "bot:suggestions", "bot:templates",
        "approval:plain-words", "schedule:cards", "bot:images", "bot:issues",
        "bot:needs-you", "bot:watches", "bot:open-work", "bot:routine-models",
        "bot:peers", "bot:last-active", "bot:memory-text"
    )

    fun capabilities(scenario: AidenDemoScenario): List<String> = buildList {
        addAll(baseCapabilities)
        addAll(optInCapabilities)
        if (scenario == AidenDemoScenario.AGENT_SLIDER) add("chat:agent-slider")
        if (scenario == AidenDemoScenario.LIVE_VOICE) add("live:voice")
    }.distinct()

    val features: List<String> = listOf(
        "chat-summaries-v1",
        "chat-visuals-v1",
        "chat-tasks-v1",
        "chat-agents-v1",
        "chat-run-input-v1",
        "chat-question-prompts-v1",
        "chat-skills-v1",
        "chat-agent-interrupt-v1",
        "chat-read-state-v1",
        "chat-triage-v1",
        "chat-fork-v1",
        "chat-fork-summary-v1",
        "chat-visual-viewer-v1",
        "chat-messages-window-v1",
        "chat-messages-window-metadata-v1",
        "spending-limits-v1",
        "bot-delete-v1",
        "bot-durable-session-v1",
        "bot-routines-v1",
        "bot-connection-requests-v1",
        "bot-presets-v1",
        "bot-memory-v1",
        "bot-proactive-v1",
        "bot-activity-v1",
        "speech-request-gzip-v1",
        "phone-run-control-v1",
        "providers-create-v1"
    )

    fun sha256(text: String): ByteArray =
        MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))

    fun base64Url(bytes: ByteArray): String =
        Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)

    fun hex16(text: String): String =
        sha256(text).take(8).joinToString("") { byte -> String.format(Locale.US, "%02x", byte) }

    fun fileId(seed: String): String = "file_" + base64Url(sha256(seed))

    fun summaryRevision(index: Int): String = String.format(Locale.US, "rev_%043d", index + 1)

    fun backupScriptId(): String = "script_" + base64Url(sha256("demo-backup-notes"))

    fun generatedUuid(seed: String): String {
        val bytes = sha256(seed)
        bytes[6] = ((bytes[6].toInt() and 0x0f) or 0x40).toByte()
        bytes[8] = ((bytes[8].toInt() and 0x3f) or 0x80).toByte()
        val hex = bytes.take(16).joinToString("") { byte -> String.format(Locale.US, "%02x", byte) }
        return "${hex.substring(0, 8)}-${hex.substring(8, 12)}-${hex.substring(12, 16)}-" +
            "${hex.substring(16, 20)}-${hex.substring(20, 32)}"
    }
}

internal data class AidenDemoChatRow(
    val id: String,
    val workspaceId: String,
    val title: String,
    val pattern: Int,
    val updatedAt: Instant,
    val createdAt: Instant,
    val summaryRevision: String,
    val order: Int
)

internal data class AidenDemoMemoryEntry(val id: String, val text: String)

internal class AidenDemoMemoryGroup(
    val entries: MutableList<AidenDemoMemoryEntry>,
    val limitChars: Int
) {
    val usedChars: Int
        get() = entries.joinToString("\n§\n") { it.text }.length

    val overBudget: Boolean get() = usedChars > limitChars
}

internal class AidenDemoMemoryState(
    var revision: String,
    var updatedAt: Instant,
    val memory: AidenDemoMemoryGroup,
    val user: AidenDemoMemoryGroup
) {
    var edits: Int = 1
}

internal class AidenDemoBotState(
    val id: String,
    var name: String,
    var purpose: String,
    var instructions: String,
    val shape: String,
    val color: String,
    val health: String,
    var sessionState: String,
    val createdAt: Instant,
    val updatedAt: Instant,
    val isRunningBot: Boolean,
    val routineName: String?,
    val routinePreview: String?,
    val lastActiveAt: Instant,
    val lastTurnEnd: String?,
    val isScout: Boolean
) {
    var revision: Int = 1
    var paused: Boolean = false
    var seq: Long = if (isRunningBot) 9 else 4
    var partial: String? = if (isRunningBot) "Checking what is still open" else null
    val entries: MutableList<MutableMap<String, Any?>> = mutableListOf()
    var approval: MutableMap<String, Any?>? = null
    var question: MutableMap<String, Any?>? = null
    var plan: MutableMap<String, Any?>? = null
    var handoff: MutableMap<String, Any?>? = null
    var accessRequest: MutableMap<String, Any?>? = null
    var issues: MutableList<MutableMap<String, Any?>>? = null
    var activity: MutableMap<String, Any?>? = null
    var messageCounter: Int = 20
    val routines: MutableList<MutableMap<String, Any?>> = mutableListOf()
    var memory: AidenDemoMemoryState = AidenDemoMemoryState(
        revision = "9f2c1a0b7d3e4f51",
        updatedAt = createdAt,
        memory = AidenDemoMemoryGroup(mutableListOf(), 4_400),
        user = AidenDemoMemoryGroup(mutableListOf(), 2_750)
    )
    val openWorkItems: MutableList<MutableMap<String, Any?>> = mutableListOf()
    val openWorkUndo: MutableList<MutableMap<String, Any?>> = mutableListOf()
    var openWorkRevision: String = "snapshot-1"
    val watches: MutableList<MutableMap<String, Any?>> = mutableListOf()
    val allowed: MutableList<MutableMap<String, Any?>> = mutableListOf()
    var peerRevision: String = "peers_v2"
    var peerRoutingDescription: String = ""
    val peerPairs: MutableList<MutableMap<String, Any?>> = mutableListOf()
    val peerExchanges: MutableList<MutableMap<String, Any?>> = mutableListOf()
    val routineModels: MutableMap<String, MutableMap<String, Any?>> = mutableMapOf()

    val displayedState: String get() = if (paused) "paused" else sessionState
    val isBlockedOrPaused: Boolean get() = paused || displayedState == "unavailable"

    fun summaryPayload(): Map<String, Any?> {
        val payload = AidenDemoJson.map(
            "id" to id,
            "name" to name,
            "purpose" to purpose,
            "avatar" to AidenDemoJson.map(
                "semantic" to AidenDemoJson.map("version" to 1, "shape" to shape, "color" to color)
            ),
            "health" to health,
            "sessionState" to displayedState,
            "createdAt" to AidenDemoJson.ts(createdAt),
            "updatedAt" to AidenDemoJson.ts(updatedAt),
            "revision" to "bot_revision_$revision",
            "lastActiveAt" to AidenDemoJson.ts(lastActiveAt)
        )
        lastTurnEnd?.let { payload["lastTurnEnd"] = it }
        if (paused) payload["paused"] = true
        if (approval != null || plan?.get("status") == "pending" || handoff != null) payload["needsYou"] = true
        return payload
    }

    fun detailPayload(scenario: AidenDemoScenario): Map<String, Any?> {
        val payload = AidenDemoJson.map(
            "id" to id,
            "name" to name,
            "purpose" to purpose,
            "instructions" to instructions,
            "avatar" to AidenDemoJson.map(
                "semantic" to AidenDemoJson.map("version" to 1, "shape" to shape, "color" to color)
            ),
            "health" to health,
            "sessionState" to displayedState,
            "access" to AidenDemoJson.map(
                "botId" to id,
                "accessMode" to "full",
                "revision" to "bot_policy_revision_$revision",
                "policyEpoch" to "bot_policy_epoch_1",
                "summary" to "Can use your Mac, shell, enabled connections, and skills."
            ),
            "modelSelection" to AidenDemoJson.map("providerId" to "provider_demo", "modelId" to "model_demo"),
            "chatActivity" to AidenDemoJson.map("level" to "summary", "wording" to "follows"),
            "createdAt" to AidenDemoJson.ts(createdAt),
            "updatedAt" to AidenDemoJson.ts(updatedAt),
            "revision" to "bot_revision_$revision"
        )
        if (scenario == AidenDemoScenario.BOT_UX) {
            payload["botMessaging"] = AidenDemoJson.map("receive" to true, "send" to true)
        }
        if (paused) payload["paused"] = true
        return payload
    }

    fun sessionPayload(): Map<String, Any?> =
        AidenDemoJson.map(
            "botId" to id,
            "epoch" to if (isRunningBot) "epoch_demo_02" else "epoch_demo_01",
            "seq" to seq,
            "state" to displayedState,
            "interrupted" to (displayedState == "interrupted"),
            "partial" to partial,
            "entries" to entries,
            "hasOlder" to false,
            "question" to (question ?: JsonNull),
            "approval" to (approval ?: JsonNull),
            "plan" to (plan ?: JsonNull),
            "handoff" to (handoff ?: JsonNull),
            "activity" to activity
        ).let { payload ->
            if (payload["partial"] == null) payload.remove("partial")
            if (payload["activity"] == null) payload.remove("activity")
            if (payload["plan"] == JsonNull) payload.remove("plan")
            if (payload["handoff"] == JsonNull) payload.remove("handoff")
            payload
        }

    fun routinesPayload(): Map<String, Any?> =
        AidenDemoJson.map("routines" to routines.map { routine -> routine.mapValues { it.value } })

    fun memoryPayload(): Map<String, Any?> {
        fun group(value: AidenDemoMemoryGroup): Map<String, Any?> = AidenDemoJson.map(
            "entries" to value.entries.map { entry -> AidenDemoJson.map("id" to entry.id, "text" to entry.text) },
            "usedChars" to value.usedChars,
            "limitChars" to value.limitChars,
            "overBudget" to value.overBudget
        )
        return AidenDemoJson.map(
            "botId" to id,
            "revision" to memory.revision,
            "readable" to true,
            "memory" to group(memory.memory),
            "user" to group(memory.user),
            "updatedAt" to AidenDemoJson.ts(memory.updatedAt)
        )
    }

    fun openWorkPayload(): Map<String, Any?> = AidenDemoJson.map(
        "botId" to id,
        "revision" to openWorkRevision,
        "items" to openWorkItems,
        "undo" to openWorkUndo
    )

    fun peerSettingsPayload(): Map<String, Any?> = AidenDemoJson.map(
        "botId" to id,
        "revision" to peerRevision,
        "routingDescription" to peerRoutingDescription,
        "pairs" to peerPairs,
        "updatedAt" to lastActiveAt.toEpochMilli(),
        "lastMutationId" to AidenDemoContent.generatedUuid("peer-$id")
    )

    fun peerCatalogPayload(peer: AidenDemoBotState): Map<String, Any?> = AidenDemoJson.map(
        "botId" to id,
        "revision" to "catalog_v1",
        "bots" to listOf(
            AidenDemoJson.map("botId" to peer.id, "name" to peer.name, "available" to true)
        )
    )

    fun peerExchangesPayload(): Map<String, Any?> = AidenDemoJson.map(
        "botId" to id,
        "revision" to "exchanges_v1",
        "exchanges" to peerExchanges
    )
}

internal class AidenDemoFixtures(
    val spec: AidenDemoMachineSpec,
    val scenario: AidenDemoScenario,
    val now: Instant
) {
    val capabilities: MutableList<String> = AidenDemoContent.capabilities(scenario).toMutableList()
    val isStudio: Boolean = spec.instanceId == AidenDemoIds.STUDIO
    val isLaptop: Boolean = spec.instanceId == AidenDemoIds.LAPTOP

    var memoryEnabled: Boolean = true
    var memoryRevision: Int = 1
    var keepAwakeEnabled: Boolean = isStudio || scenario == AidenDemoScenario.REV71
    var keepAwakeRevision: Int = 1
    var scheduleSettingsEnabled: Boolean = true
    var scheduleSettingsDefaultNotify: Boolean = true
    var scheduleSettingsRevision: Int = 1
    var liveVoiceStarted: Boolean = false

    val readChatIds: MutableSet<String> = mutableSetOf()
    val answeredPromptChatIds: MutableSet<String> = mutableSetOf()
    val pinByChat: MutableMap<String, Instant> = mutableMapOf()
    val doneByChat: MutableMap<String, Instant> = mutableMapOf()
    val snoozeByChat: MutableMap<String, Instant> = mutableMapOf()
    val triageRevisionByChat: MutableMap<String, Int> = mutableMapOf()
    val answeredRunApprovals: MutableSet<String> = mutableSetOf()
    val answeredRunQuestions: MutableSet<String> = mutableSetOf()
    val chatRevisions: MutableMap<String, Int> = mutableMapOf()
    val chatSelections: MutableMap<String, AidenDemoChatSelection> = mutableMapOf()
    val extraMessages: MutableMap<String, MutableList<Map<String, Any?>>> = mutableMapOf()
    val forkChats: MutableMap<String, Map<String, Any?>> = mutableMapOf()
    val turnsByStream: MutableMap<String, AidenDemoTurn> = mutableMapOf()
    val turnsByChat: MutableMap<String, MutableList<AidenDemoTurn>> = mutableMapOf()
    var turnCounter: Int = 1
    var forkCounter: Int = 1
    val createdWorkspaces: MutableList<MutableMap<String, Any?>> = mutableListOf()
    val workspaceOverrides: MutableMap<String, MutableMap<String, Any?>> = mutableMapOf()
    val scheduledTaskEnabled: MutableMap<String, Boolean> = mutableMapOf()
    val scheduledTaskRevisions: MutableMap<String, Int> = mutableMapOf()
    val scheduledTaskLastResult: MutableMap<String, String> = mutableMapOf()
    val workspaceFiles: MutableMap<String, MutableMap<String, String>> = mutableMapOf()
    val bots: LinkedHashMap<String, AidenDemoBotState> = linkedMapOf()
    var selectedSpeechModelId: String = "parakeet-v3"
    val extraProviders: MutableList<Map<String, Any?>> = mutableListOf()

    val rows: List<AidenDemoChatRow> = buildRows()

    init {
        buildBots()
        seedFiles()
    }

    private fun at(secondsAgo: Long): Instant = now.minusSeconds(secondsAgo)

    private fun buildRows(): List<AidenDemoChatRow> {
        val titles = listOf(
            "Fix the flaky upload test",
            "Plan the Q3 roadmap",
            "Summarise the design review",
            "Refactor the settings screen",
            "Draft release notes",
            "Triage new crash reports",
            "Compare two caching strategies",
            "Rename the onboarding assets",
            "Review the auth change",
            "Tidy up the CI config",
            "Write migration notes",
            "Check the invoice export",
            "Sketch the empty state",
            "Audit unused dependencies"
        )
        val result = mutableListOf<AidenDemoChatRow>()
        val studioCount = if (scenario == AidenDemoScenario.INBOX_PROMPTS) 7 else 6
        for (index in 0 until studioCount) {
            val updatedAt = at(5 * 60L + index * 37 * 60L)
            val workspaceId = if (index % 3 == 2) AidenDemoIds.WORKSPACE_NOTES else AidenDemoIds.WORKSPACE_APP
            result += AidenDemoChatRow(
                id = "chat_studio_${index + 1}",
                workspaceId = workspaceId,
                title = titles[index % titles.size],
                pattern = index,
                updatedAt = updatedAt,
                createdAt = updatedAt.minusSeconds(30 * 60),
                summaryRevision = AidenDemoContent.summaryRevision(index),
                order = index
            )
        }
        for (index in 0 until 3) {
            val order = studioCount + index
            val updatedAt = at(5 * 60L + order * 37 * 60L)
            val workspaceId = if (index % 3 == 2) AidenDemoIds.WORKSPACE_NOTES else AidenDemoIds.WORKSPACE_APP
            result += AidenDemoChatRow(
                id = "chat_laptop_${index + 1}",
                workspaceId = workspaceId,
                title = titles[(6 + index) % titles.size],
                pattern = 4 + index,
                updatedAt = updatedAt,
                createdAt = updatedAt.minusSeconds(30 * 60),
                summaryRevision = AidenDemoContent.summaryRevision(order),
                order = order
            )
        }
        for (row in result) {
            if (row.pattern == 5) pinByChat[row.id] = row.updatedAt
            if (scenario == AidenDemoScenario.INBOX_PROMPTS && row.id == "chat_studio_7") {
                doneByChat[row.id] = row.updatedAt
            }
        }
        return result
    }

    private fun buildBots() {
        val scoutUpdated = at(60 * 60)
        val scout = AidenDemoBotState(
            id = AidenDemoIds.BOT_SCOUT,
            name = "Scout",
            purpose = "Finds the signal in a busy week",
            instructions = "Find the important signal, explain it plainly, and keep the owner in control.",
            shape = "orb",
            color = "rose",
            health = "ready",
            sessionState = "idle",
            createdAt = at(3 * 86_400),
            updatedAt = scoutUpdated,
            isRunningBot = false,
            routineName = "Morning brief",
            routinePreview = "Brief me on yesterday's work.",
            lastActiveAt = if (isStudio) at(3 * 60 * 60) else at(4 * 60 * 60),
            lastTurnEnd = if (isStudio) "stopped" else "failed",
            isScout = true
        )
        scout.entries += AidenDemoJson.map(
            "type" to "message", "id" to "entry_1", "role" to "user",
            "text" to "Plan my week, please.", "createdAt" to AidenDemoJson.ts(at(2 * 60 * 60))
        )
        scout.entries += AidenDemoJson.map(
            "type" to "message", "id" to "entry_2", "role" to "assistant",
            "text" to "Here is a first pass at your week.\n\n- Monday: roadmap review\n- Wednesday: design critique\n- Friday: release notes",
            "createdAt" to AidenDemoJson.ts(at(2 * 60 * 60 - 20))
        )
        scout.entries += AidenDemoJson.map(
            "type" to "memory_update", "id" to "entry_memory_1",
            "text" to "Prefers short summaries with the decision first.",
            "createdAt" to AidenDemoJson.ts(at(2 * 60 * 60 - 40))
        )
        if (scenario == AidenDemoScenario.BOT_UX) {
            scout.entries += uxEntries()
            scout.approval = botApprovalPayload()
        }
        scout.routines += routine(
            botId = scout.id,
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
        scout.routines += routine(
            botId = scout.id,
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
            scout,
            memoryTexts = listOf(
                "Weekly meal plan is vegetarian except Fridays.",
                "Weekly planning notes: keep Monday mornings for deep work, batch meetings on Tuesday and Thursday afternoons, leave Friday after 3 PM free, flag anything that moves a deadline, and ask before booking travel."
            ),
            userTexts = listOf("Prefers short answers.", "Has two kids, Mia (8) and Leo (5).")
        )
        seedOpenWork(scout, running = false)
        seedWatches(scout)
        seedAllowed(scout)
        bots[scout.id] = scout

        val hostBot = if (isStudio) {
            AidenDemoBotState(
                id = AidenDemoIds.BOT_RELAY,
                name = "Relay",
                purpose = "Keeps the release on track",
                instructions = "Keeps the release on track. Chase what is late, and say when something needs a person.",
                shape = "hex",
                color = "sky",
                health = "ready",
                sessionState = "running",
                createdAt = at(6 * 86_400),
                updatedAt = at(120),
                isRunningBot = true,
                routineName = "Release check",
                routinePreview = "Two checklist items are still open.",
                lastActiveAt = at(120),
                lastTurnEnd = null,
                isScout = false
            )
        } else {
            AidenDemoBotState(
                id = AidenDemoIds.BOT_COURIER,
                name = "Courier",
                purpose = "Sorts the travel inbox",
                instructions = "Sorts the travel inbox. Ask before sending anything on my behalf.",
                shape = "drop",
                color = "mint",
                health = "ready",
                sessionState = "idle",
                createdAt = at(6 * 86_400),
                updatedAt = at(3 * 3600),
                isRunningBot = false,
                routineName = "Inbox sweep",
                routinePreview = "Filed four receipts and one boarding pass.",
                lastActiveAt = at(3 * 3600),
                lastTurnEnd = null,
                isScout = false
            )
        }
        hostBot.entries += AidenDemoJson.map(
            "type" to "message", "id" to "entry_${hostBot.id}_1", "role" to "user",
            "text" to "What is left before Friday? And no deploys after 5 PM.",
            "createdAt" to AidenDemoJson.ts(at(90))
        )
        hostBot.entries += AidenDemoJson.map(
            "type" to "memory_update", "id" to "entry_${hostBot.id}_2",
            "text" to "No deploys after 5 PM",
            "createdAt" to AidenDemoJson.ts(at(80))
        )
        if (hostBot.isRunningBot) {
            hostBot.activity = AidenDemoJson.map("phase" to "reading", "startedAt" to at(30).toEpochMilli())
            hostBot.plan = activePlanPayload()
        }
        hostBot.routines += routine(
            botId = hostBot.id,
            id = if (isStudio) AidenDemoIds.ROUTINE_RELAY_RELEASE_CHECK else AidenDemoIds.ROUTINE_COURIER_INBOX_SWEEP,
            name = if (isStudio) "Release check" else "Inbox sweep",
            message = "Go through today's list and report what is open.",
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
            hostBot,
            memoryTexts = listOf("${hostBot.name} reports on Fridays after the checklist is green."),
            userTexts = listOf("Prefers the weekly digest on Monday mornings.")
        )
        seedOpenWork(hostBot, running = hostBot.isRunningBot)
        seedWatches(hostBot)
        seedAllowed(hostBot)
        bots[hostBot.id] = hostBot

        for (bot in bots.values) {
            val peer = bots.values.firstOrNull { it.id != bot.id }
            bot.peerRoutingDescription = "Ask me to coordinate with ${peer?.name ?: "other Bots"} and prepare the final update."
            if (peer != null) {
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
    }

    private fun uxEntries(): List<MutableMap<String, Any?>> {
        val at = AidenDemoJson.ts(at(3600))
        return listOf(
            AidenDemoJson.map(
                "type" to "settings_change", "id" to "entry_demo_ux_1", "changeId" to "change_demo_held",
                "mode" to "held", "status" to "pending", "title" to "Update instructions?",
                "fields" to listOf("instructions"), "lines" to listOf("Instructions: 2 lines changed"),
                "heldReason" to "outside_content",
                "instructions" to "Plan my week.\nKeep Fridays free after 3 PM.\nAsk before booking travel.",
                "previousInstructions" to "Plan my week.\nAsk before booking travel.",
                "instructionsDiff" to listOf(
                    AidenDemoJson.map("kind" to "same", "text" to "Plan my week."),
                    AidenDemoJson.map("kind" to "added", "text" to "Keep Fridays free after 3 PM."),
                    AidenDemoJson.map("kind" to "same", "text" to "Ask before booking travel.")
                ),
                "undoable" to false, "createdAt" to at
            ),
            AidenDemoJson.map(
                "type" to "settings_change", "id" to "entry_demo_ux_2", "changeId" to "change_demo_applied",
                "mode" to "applied", "status" to "pending", "title" to "Settings updated",
                "fields" to listOf("name"), "lines" to listOf("Name: Planner → Scout"),
                "undoable" to true, "createdAt" to at
            ),
            AidenDemoJson.map(
                "type" to "skill_proposal", "id" to "entry_demo_ux_3",
                "proposalId" to "8d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a62",
                "name" to "Weekly review", "description" to "Sum up the week every Friday.",
                "reason" to "You asked for this three weeks running.", "update" to false,
                "preview" to "# Weekly review\n\nList what moved, what slipped and what is next.",
                "status" to "pending", "createdAt" to at
            ),
            AidenDemoJson.map(
                "type" to "lesson", "id" to "entry_demo_ux_4", "lessonId" to "lesson_demo_1",
                "kind" to "proposal", "text" to "Skip meetings before 9 AM.",
                "routineName" to "Weekly plan", "runs" to 3, "status" to "pending", "createdAt" to at
            ),
            AidenDemoJson.map(
                "type" to "lesson", "id" to "entry_demo_ux_5", "lessonId" to "lesson_demo_2",
                "kind" to "learned", "text" to "Times in 24-hour format.",
                "status" to "active", "createdAt" to at
            ),
            AidenDemoJson.map(
                "type" to "memory_tidy", "id" to "entry_demo_ux_6", "changeId" to "learning_demo_1",
                "createdAt" to at
            ),
            AidenDemoJson.map(
                "type" to "routine_proposal", "id" to "entry_demo_ux_8",
                "proposalId" to AidenDemoIds.ROUTINE_PROPOSAL_ID, "name" to "Weekly meal plan",
                "prompt" to "Plan this week's meals and the shopping list.",
                "label" to "Every Sunday at 9:00 AM", "status" to "pending", "createdAt" to at
            )
        )
    }

    private fun seedMemory(bot: AidenDemoBotState, memoryTexts: List<String>, userTexts: List<String>) {
        val memoryEntries = memoryTexts.map { text ->
            AidenDemoMemoryEntry(AidenDemoContent.hex16("memory\u0000$text"), text)
        }.toMutableList()
        val userEntries = userTexts.map { text ->
            AidenDemoMemoryEntry(AidenDemoContent.hex16("user\u0000$text"), text)
        }.toMutableList()
        bot.memory = AidenDemoMemoryState(
            revision = AidenDemoContent.hex16("revision-${bot.id}"),
            updatedAt = at(5_400),
            memory = AidenDemoMemoryGroup(memoryEntries, 4_400),
            user = AidenDemoMemoryGroup(userEntries, 2_750)
        )
    }

    private fun seedOpenWork(bot: AidenDemoBotState, running: Boolean) {
        val firstId = AidenDemoContent.generatedUuid("open-work-${bot.id}-1")
        val firstRevision = "item-2"
        bot.openWorkItems += AidenDemoJson.map(
            "id" to firstId,
            "revision" to firstRevision,
            "title" to "Review the project brief",
            "note" to "Check the assumptions and note open questions.",
            "state" to "open",
            "createdAt" to at(6000).toEpochMilli(),
            "updatedAt" to at(5400).toEpochMilli(),
            "source" to AidenDemoJson.map("kind" to "person", "submissionId" to "10", "entryId" to "11"),
            "links" to listOf(AidenDemoJson.map("kind" to "source", "submissionId" to "10", "entryId" to "11")),
            "execution" to AidenDemoJson.map(
                "state" to if (running) "running" else "idle",
                "canStop" to running
            )
        )
        val secondId = AidenDemoContent.generatedUuid("open-work-${bot.id}-2")
        bot.openWorkItems += AidenDemoJson.map(
            "id" to secondId,
            "revision" to "item-1",
            "title" to "Wait for the design export",
            "note" to "The export arrives tomorrow morning.",
            "state" to "waiting",
            "waitingReason" to "Waiting for the design export",
            "createdAt" to at(9000).toEpochMilli(),
            "updatedAt" to at(8000).toEpochMilli(),
            "source" to AidenDemoJson.map("kind" to "person", "submissionId" to "12", "entryId" to "13"),
            "links" to listOf(AidenDemoJson.map("kind" to "source", "submissionId" to "12", "entryId" to "13")),
            "execution" to AidenDemoJson.map("state" to "queued", "canStop" to false)
        )
    }

    private fun seedWatches(bot: AidenDemoBotState) {
        bot.watches += AidenDemoJson.map(
            "id" to "11111111-1111-4111-8111-111111111111",
            "botId" to bot.id,
            "revision" to now.toEpochMilli().toString(),
            "name" to "Project mail",
            "prompt" to "Summarize new project messages for me.",
            "templateId" to "mail_messages",
            "condition" to AidenDemoJson.map(
                "kind" to "email",
                "sender" to "sender@example.test",
                "unreadOnly" to true
            ),
            "everyMinutes" to 15,
            "source" to AidenDemoJson.map(
                "providerLabel" to "iMCP Mail",
                "accountLabel" to "person@example.test",
                "resourceLabel" to "Inbox"
            ),
            "enabled" to true,
            "state" to "unchanged",
            "lastCheckAt" to at(300).toEpochMilli(),
            "nextCheckAt" to at(-600).toEpochMilli()
        )
    }

    private fun seedAllowed(bot: AidenDemoBotState) {
        val addedAt = AidenDemoJson.ts(at(86_400))
        bot.allowed += AidenDemoJson.map(
            "id" to "allowed-rule-01",
            "kind" to "rule",
            "what" to "Google Calendar · Create event",
            "addedAt" to addedAt,
            "uses" to 0
        )
        bot.allowed += AidenDemoJson.map(
            "id" to "allowed-rule-02",
            "kind" to "rule",
            "what" to "Click on amazon.com",
            "addedAt" to addedAt,
            "uses" to 12,
            "lastUsedAt" to AidenDemoJson.ts(at(3600))
        )
        bot.allowed += AidenDemoJson.map(
            "id" to "folder_root_1",
            "kind" to "folder",
            "what" to "Folder · ~/Documents/Reports 1",
            "addedAt" to addedAt
        )
    }

    private fun routine(
        botId: String,
        id: String,
        name: String,
        message: String,
        schedule: Map<String, Any?>,
        label: String,
        enabled: Boolean,
        nextRunAt: Instant?,
        lastRunAt: Instant?,
        lastResult: String?,
        lastError: String?,
        updatedAt: Instant,
        revision: String
    ): MutableMap<String, Any?> = AidenDemoJson.map(
        "id" to id,
        "botId" to botId,
        "name" to name,
        "message" to message,
        "schedule" to schedule,
        "timezone" to "America/Los_Angeles",
        "label" to label,
        "enabled" to enabled,
        "nextRunAt" to nextRunAt?.let { AidenDemoJson.ts(it) },
        "lastRunAt" to lastRunAt?.let { AidenDemoJson.ts(it) },
        "lastResult" to lastResult,
        "lastError" to lastError,
        "updatedAt" to AidenDemoJson.ts(updatedAt),
        "revision" to revision
    ).let { payload ->
        if (payload["nextRunAt"] == null) payload.remove("nextRunAt")
        if (payload["lastRunAt"] == null) payload.remove("lastRunAt")
        if (payload["lastResult"] == null) payload.remove("lastResult")
        if (payload["lastError"] == null) payload.remove("lastError")
        payload
    }

    private fun botApprovalPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
        "waitId" to AidenDemoIds.BOT_APPROVAL_WAIT_ID,
        "toolCallId" to "call_demo_ux",
        "toolName" to "web_fetch",
        "summary" to "Fetch https://example.com/menu",
        "canAllow" to true,
        "alwaysCount" to 4,
        "card" to AidenDemoJson.map(
            "kind" to "generic",
            "title" to "Review before Fetch web page → example.com",
            "arguments" to listOf(
                AidenDemoJson.map("key" to "site", "value" to "example.com"),
                AidenDemoJson.map("key" to "tool", "value" to "Fetch web page")
            ),
            "body" to AidenDemoJson.map("format" to "text", "text" to "Fetch https://example.com/menu"),
            "notes" to listOf("You’ve allowed this 4 times in the last 2 weeks."),
            "buttons" to listOf(
                AidenDemoJson.map("label" to "Deny", "decision" to "deny", "answered" to "Denied"),
                AidenDemoJson.map("label" to "Allow once", "decision" to "allow", "answered" to "Allowed once"),
                AidenDemoJson.map(
                    "label" to "Always allow this tool",
                    "decision" to "allow",
                    "scope" to "always",
                    "answered" to "Always allowed"
                )
            )
        )
    )

    private fun activePlanPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
        "planId" to "plan-demo-release",
        "status" to "active",
        "title" to "Ship the release",
        "why" to "Finish the checklist and post the notes.",
        "steps" to listOf(
            AidenDemoJson.map("text" to "Collect open checklist items", "status" to "done"),
            AidenDemoJson.map("text" to "Post the release notes", "status" to "pending")
        ),
        "items" to listOf(
            AidenDemoJson.map("line" to "Commands · in its own folder", "details" to emptyList<String>()),
            AidenDemoJson.map("line" to "Files · read the release checklist", "details" to listOf("Release checklist"))
        ),
        "from" to "Relay"
    )

    private fun seedFiles() {
        workspaceFiles[AidenDemoIds.WORKSPACE_APP] = linkedMapOf(
            "README.md" to "# Aiden Agent\n\nA private desktop agent.\n",
            "docs/release-notes.md" to "# Release notes\n\n## Upload retry\n\nUploads retry a timed-out chunk.\n",
            "Sources/Upload/Uploader.swift" to "final class Uploader {\n    func upload() async throws {}\n}\n"
        )
        workspaceFiles[AidenDemoIds.WORKSPACE_NOTES] = linkedMapOf(
            "Reading list.md" to "# Reading list\n\n- The Design of Everyday Things\n- The Pragmatic Programmer\n"
        )
    }

    // MARK: - Server and capabilities

    fun serverPayload(): Map<String, Any?> = AidenDemoJson.map(
        "protocolVersion" to 1,
        "instanceId" to spec.instanceId,
        "name" to spec.displayName,
        "appVersion" to AidenDemoContent.APP_VERSION,
        "capabilities" to capabilities,
        "serverCapabilities" to capabilities,
        "features" to AidenDemoContent.features,
        "connectionMode" to "both",
        "minimumClientVersion" to "1.0.0",
        "serverTime" to AidenDemoJson.ts(now),
        "host" to AidenDemoJson.map("platform" to "darwin", "kind" to "desktop")
    )

    fun applyCapabilities(accepts: List<String>): Map<String, Any?> {
        for (capability in accepts) {
            if (capability !in capabilities) capabilities += capability
        }
        return AidenDemoJson.map("capabilities" to capabilities)
    }

    // MARK: - Workspaces

    private fun workspaceBase(
        id: String,
        name: String,
        revision: Int,
        extra: Map<String, Any?> = emptyMap()
    ): MutableMap<String, Any?> {
        val created = AidenDemoJson.ts(at(86_400))
        val payload = AidenDemoJson.map(
            "id" to id,
            "name" to name,
            "permission" to "ask",
            "memoryEnabled" to true,
            "hasFolder" to true,
            "isManagedWorktree" to false,
            "createdAt" to created,
            "updatedAt" to created,
            "revision" to "workspace_revision_$revision"
        )
        for ((key, value) in extra) payload[key] = value
        return payload
    }

    fun workspacesPayload(): List<Map<String, Any?>> {
        val base = mutableListOf<Map<String, Any?>>()
        base += buildWorkspace(AidenDemoIds.WORKSPACE_APP) { payload ->
            payload["name"] = "Aiden Agent"
            payload["git"] = AidenDemoJson.map(
                "isRepo" to true,
                "branch" to "feature/mobile",
                "uncommitted" to 2,
                "ahead" to 2,
                "behind" to 0
            )
        }
        base += buildWorkspace(AidenDemoIds.WORKSPACE_NOTES) { payload ->
            payload["name"] = "Notes"
        }
        base += buildWorkspace(AidenDemoIds.WORKSPACE_NO_WORKSPACE) { payload ->
            payload["name"] = "No workspace"
            payload["noWorkspace"] = true
        }
        base += buildWorkspace(AidenDemoIds.WORKSPACE_PROTOTYPE) { payload ->
            payload["name"] = "Prototype"
        }
        base += buildWorkspace(AidenDemoIds.WORKSPACE_UPLOAD_RETRY) { payload ->
            payload["name"] = "Upload retry"
            payload["isManagedWorktree"] = true
            payload["git"] = AidenDemoJson.map(
                "isRepo" to true,
                "branch" to "fix/upload-retry",
                "uncommitted" to 0,
                "ahead" to 1,
                "behind" to 0
            )
        }
        base += createdWorkspaces
        return base
    }

    private fun buildWorkspace(id: String, configure: (MutableMap<String, Any?>) -> Unit): MutableMap<String, Any?> {
        val known = when (id) {
            AidenDemoIds.WORKSPACE_APP -> Triple("Aiden Agent", 7, mapOf<String, Any?>(
                "git" to AidenDemoJson.map("isRepo" to true, "branch" to "feature/mobile", "uncommitted" to 2)
            ))
            AidenDemoIds.WORKSPACE_NOTES -> Triple("Notes", 1, emptyMap())
            AidenDemoIds.WORKSPACE_NO_WORKSPACE -> Triple("No workspace", 2, mapOf("noWorkspace" to true))
            AidenDemoIds.WORKSPACE_PROTOTYPE -> Triple("Prototype", 3, emptyMap())
            AidenDemoIds.WORKSPACE_UPLOAD_RETRY -> Triple("Upload retry", 1, mapOf(
                "isManagedWorktree" to true,
                "git" to AidenDemoJson.map("isRepo" to true, "branch" to "fix/upload-retry", "uncommitted" to 0)
            ))
            else -> Triple(id, 1, emptyMap())
        }
        val payload = workspaceBase(id, known.first, known.second, known.third)
        configure(payload)
        workspaceOverrides[id]?.let { override ->
            for ((key, value) in override) payload[key] = value
        }
        return payload
    }

    fun workspacePayload(id: String): Map<String, Any?>? =
        workspacesPayload().firstOrNull { it["id"] == id }

    fun updateWorkspace(id: String, body: JsonObject?): AidenDemoReply? {
        val existing = buildWorkspace(id) { }
        if (workspacesPayload().none { it["id"] == id }) return null
        val override = workspaceOverrides.getOrPut(id) { mutableMapOf() }
        body?.stringValue("name")?.takeIf { it.isNotBlank() }?.let {
            override["name"] = it
        }
        body?.stringValue("permission")?.takeIf { it in setOf("full", "ask", "none") }?.let {
            override["permission"] = it
        }
        body?.booleanValue("memoryEnabled")?.let { override["memoryEnabled"] = it }
        val revisionNumber = (existing["revision"] as? String)?.removePrefix("workspace_revision_")?.toIntOrNull() ?: 1
        override["revision"] = "workspace_revision_${revisionNumber + 1}"
        override["updatedAt"] = AidenDemoJson.ts(now)
        return AidenDemoReply.json(workspacePayload(id))
    }

    fun createWorkspace(body: JsonObject?): AidenDemoReply {
        val mode = body?.stringValue("mode") ?: "folderless"
        val name = body?.stringValue("name")?.takeIf { it.isNotBlank() }
            ?: if (mode == "scratch") "Scratch" else "New workspace"
        val id = "workspace_demo_${createdWorkspaces.size + 1}"
        val payload = workspaceBase(id, name, 1, mapOf("isManagedWorktree" to (mode == "scratch")))
        if (mode == "scratch") {
            payload["name"] = name
        }
        createdWorkspaces += payload
        return AidenDemoReply.json(workspacePayload(id), status = 201)
    }

    // MARK: - Chat summaries and chats

    fun rowsSorted(): List<AidenDemoChatRow> =
        rows.sortedWith(compareByDescending<AidenDemoChatRow> { it.updatedAt }.thenBy { it.id })

    private fun rowById(id: String): AidenDemoChatRow? = rows.firstOrNull { it.id == id }

    private fun chatStateFor(row: AidenDemoChatRow): String {
        val base = when (row.pattern) {
            0 -> "needs_approval"
            1 -> "working"
            2 -> "needs_input"
            else -> "idle"
        }
        if (row.id in answeredPromptChatIds && (base == "needs_approval" || base == "needs_input")) return "idle"
        return base
    }

    private fun summaryPayload(row: AidenDemoChatRow): Map<String, Any?> {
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

    fun chatSummariesPayload(limit: Int, cursor: String?): Map<String, Any?> {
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

    private fun parseCursorOffset(cursor: String?): Int {
        if (cursor == null) return 0
        val raw = cursor.removePrefix("cur_").substringBefore('.')
        return raw.toIntOrNull()?.coerceAtLeast(0) ?: 0
    }

    fun legacyChatsPayload(workspaceId: String?): Map<String, Any?> {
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

    fun markChatRead(chatId: String) {
        readChatIds += chatId
    }

    fun triageReply(chatId: String, body: JsonObject?): AidenDemoReply {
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

    fun chatPayload(id: String): Map<String, Any?>? {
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

    private fun baseNewChatMessages(id: String): List<Map<String, Any?>> = emptyList()

    private fun buildChat(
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

    private fun messagesFor(row: AidenDemoChatRow): List<Map<String, Any?>> {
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

    private fun richMarkdownAnswer(): String = """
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

    private fun standardAnswer(title: String, pattern: Int): String = when (pattern) {
        1 -> "Here is a first pass on \"$title\".\n\n1. Ship the Inbox rework\n2. Cut the old shell\n3. Fold Bots into the same list\n\nThe risky item is step two.\n\n```text\npriority: shell → Inbox → Bots\n```"
        2 -> "The design review had three themes: spacing, empty states, and the composer. Spacing is mostly done: see the [spacing notes](https://example.com/spacing).\n\n> Keep the composer quiet until there is something to say.\n\n- Spacing\n- Empty states\n- Composer"
        3 -> "I tried to refactor the settings screen, but the last test run failed before the change landed.\n\n```text\nSettingsScreenTests: expected 12 rows, found 9\n```\n\nRetry once the missing section is back."
        else -> "Here is where we stand on \"$title\".\n\n- The current state is stable\n- The next step is to verify on device\n\nSee the [notes](https://example.com/notes) for details."
    }

    fun messagesWindowPayload(chatId: String, limit: Int, before: String?): Map<String, Any?>? {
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

    fun tasksPayload(chatId: String): Map<String, Any?> {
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

    fun agentsPayload(chatId: String, turnId: String?): Map<String, Any?> = AidenDemoJson.map(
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

    fun chatSkillsPayload(): Map<String, Any?> {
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

    fun forkChat(sourceId: String, body: JsonObject?): AidenDemoReply {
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

    fun forkSummaryAction(chatId: String, action: String): AidenDemoReply {
        if (action == "cancel") return AidenDemoReply.json(AidenDemoJson.map("cancelled" to false))
        val chat = chatPayload(chatId) ?: return notFound()
        return AidenDemoReply.json(chat)
    }

    fun deleteChat(chatId: String): AidenDemoReply = AidenDemoReply.empty(204)

    fun createChat(body: JsonObject?): AidenDemoReply {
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

    // MARK: - Inbox prompts / runs

    private fun promptChatFor(chatId: String): Pair<String, String?>? {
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

    fun currentRunEvents(chatId: String): List<Map<String, Any?>>? {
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

    fun currentRunPrompt(chatId: String): Map<String, Any?> {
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

    private fun inboxApprovalPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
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

    private fun inboxQuestionPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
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

    fun respondRunApproval(runId: String, approvalId: String, body: JsonObject?): AidenDemoReply {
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

    fun respondRunQuestion(runId: String, promptId: String, body: JsonObject?): AidenDemoReply {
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

    fun cancelRun(runId: String, chatId: String): Map<String, Any?> = AidenDemoJson.map(
        "runId" to runId,
        "chatId" to chatId,
        "state" to "cancelled",
        "cancelRequested" to true
    )

    // MARK: - Turn streaming / Agent Slider

    fun startTurn(chatId: String, body: JsonObject?): AidenDemoReply {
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

    private fun updateChatSelectionAfterTurn(chatId: String, turn: AidenDemoTurn) {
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

    private fun replyText(modelId: String?, thinkingLevel: String?): String {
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

    fun streamEventsPayload(streamId: String): List<Map<String, Any?>>? {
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

    fun streamStatusPayload(streamId: String): Map<String, Any?>? {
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

    fun streamApprovalPayload(streamId: String): Map<String, Any?>? {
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

    fun streamQuestionPayload(streamId: String): Map<String, Any?>? {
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

    fun respondApproval(approvalId: String, body: JsonObject?): Map<String, Any?> = AidenDemoJson.map(
        "approvalId" to approvalId,
        "decision" to (body?.stringValue("decision") ?: "deny"),
        "resolvedAt" to AidenDemoJson.ts(now)
    ).let { payload ->
        body?.stringValue("scope")?.let { payload["scope"] = it }
        payload
    }

    // MARK: - Models and usage

    fun modelCatalogPayload(): Map<String, Any?> {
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

    fun createProviderReceipt(body: JsonObject?): AidenDemoReply {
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

    fun usagePayload(range: String): Map<String, Any?> {
        val scale = if (isStudio) 1.0 else 0.4
        val today = LocalDate.from(now.atZone(ZoneOffset.UTC))
        val spanDays = when (range) {
            "7d" -> 7
            "30d" -> 30
            "90d" -> 90
            "1y" -> 365
            "month" -> today.dayOfMonth
            else -> 120
        }
        val fmt = DateTimeFormatter.ISO_LOCAL_DATE
        fun key(daysAgo: Int): String = fmt.format(today.minusDays(daysAgo.toLong()))
        data class Day(val daysAgo: Int, val hosted: Int, val local: Int, val failed: Int)
        val history = (0 until 120).mapNotNull { daysAgo ->
            if (daysAgo >= 9 && (daysAgo * 7) % 5 == 0 || daysAgo == 9) return@mapNotNull null
            val base = 3 + (daysAgo * 13) % 17
            val total = maxOf(1, Math.round(base * scale).toInt())
            val local = total / 3
            Day(daysAgo, total - local, local, if (daysAgo % 11 == 0) 1 else 0)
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
        val cost = inRange.sumOf { it.hosted } * costPerRequest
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
        val fast = hosted / 4
        val large = hosted - fast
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
        val models = buildList {
            if (large > 0) add(hostedModel("model_demo", "Demo Large", large))
            if (fast > 0) add(hostedModel("model_demo_fast", "Demo Fast", fast))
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
        }.sortedByDescending { it["requests"] as? Int ?: 0 }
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

    fun botSpendingPayload(): Map<String, Any?> {
        val today = LocalDate.from(now.atZone(ZoneOffset.UTC))
        val monthStart = YearMonth.from(today).atDay(1).atStartOfDay(ZoneOffset.UTC).toInstant()
        val monthEnd = YearMonth.from(today).plusMonths(1).atDay(1).atStartOfDay(ZoneOffset.UTC).toInstant()
        val monthUsage = usagePayload("month")
        val totals = monthUsage["totals"] as? Map<*, *>
        val monthCost = (totals?.get("hostedCostUsd") as? Number)?.toDouble() ?: 20.0
        val runningBot = bots.values.firstOrNull { it.isRunningBot } ?: bots.values.first()
        val otherBot = bots.values.firstOrNull { it.id != runningBot.id }
        fun share(fraction: Double): Double {
            val raw = monthCost * fraction
            val wholeCents = Math.floor(raw * 100.0) / 100.0
            return if (wholeCents > 0) wholeCents else maxOf(0.01, raw)
        }
        val runningSpent = share(0.6)
        val runningLimit = maxOf(1.0, Math.ceil(runningSpent / 0.8))
        val rows = mutableListOf<Map<String, Any?>>()
        rows += AidenDemoJson.map(
            "botId" to runningBot.id,
            "spentUsd" to runningSpent,
            "periodStart" to AidenDemoJson.ts(monthStart),
            "periodEnd" to AidenDemoJson.ts(monthEnd),
            "limitUsd" to runningLimit
        )
        if (otherBot != null) {
            rows += AidenDemoJson.map(
                "botId" to otherBot.id,
                "spentUsd" to share(0.25),
                "periodStart" to AidenDemoJson.ts(monthStart),
                "periodEnd" to AidenDemoJson.ts(monthEnd),
                "limitUsd" to JsonNull
            )
        }
        return AidenDemoJson.map(
            "periodStart" to AidenDemoJson.ts(monthStart),
            "bots" to rows
        )
    }

    fun keepAwakePayload(): Map<String, Any?> = AidenDemoJson.map(
        "revision" to "keep_awake_revision_$keepAwakeRevision",
        "supported" to true,
        "enabled" to keepAwakeEnabled,
        "active" to keepAwakeEnabled
    )

    fun updateKeepAwake(body: JsonObject?): Map<String, Any?> {
        body?.booleanValue("enabled")?.let { enabled ->
            if (enabled != keepAwakeEnabled) {
                keepAwakeEnabled = enabled
                keepAwakeRevision += 1
            }
        }
        return keepAwakePayload()
    }

    fun memorySettingsPayload(): Map<String, Any?> = AidenDemoJson.map(
        "enabled" to memoryEnabled,
        "revision" to "memory_settings_revision_$memoryRevision"
    )

    fun updateMemorySettings(body: JsonObject?): Map<String, Any?> {
        body?.booleanValue("enabled")?.let { enabled ->
            if (enabled != memoryEnabled) {
                memoryEnabled = enabled
                memoryRevision += 1
            }
        }
        return memorySettingsPayload()
    }

    // MARK: - Artifacts

    fun artifactsPayload(workspaceId: String): Map<String, Any?>? {
        if (workspacePayload(workspaceId) == null) return null
        val pages: List<Triple<String, String, Long>> = when (workspaceId) {
            AidenDemoIds.WORKSPACE_APP -> listOf(
                Triple(AidenDemoIds.ARTIFACT_RELEASE_CHECKLIST, "Release checklist", 2L),
                Triple(AidenDemoIds.ARTIFACT_WEEKLY_METRICS, "Weekly metrics", 26L),
                Triple(AidenDemoIds.ARTIFACT_CRASH_TRIAGE, "Crash triage board for the 0.30 release, by area and owner", 74L)
            )
            AidenDemoIds.WORKSPACE_NOTES -> listOf(
                Triple(AidenDemoIds.ARTIFACT_READING_LIST, "Reading list", 50L)
            )
            else -> emptyList()
        }
        val artifacts = pages.map { (id, title, hoursAgo) ->
            AidenDemoJson.map(
                "id" to id,
                "title" to title,
                "kind" to "page",
                "updatedAt" to AidenDemoJson.ts(now.minusSeconds(hoursAgo * 3600))
            )
        }
        return AidenDemoJson.map("artifacts" to artifacts)
    }

    fun artifactDocument(workspaceId: String, artifactId: String, dark: Boolean): AidenDemoReply? {
        val list = artifactsPayload(workspaceId) ?: return null
        val artifacts = (list["artifacts"] as? List<*>)?.filterIsInstance<Map<*, *>>().orEmpty()
        val artifact = artifacts.firstOrNull { it["id"] == artifactId } ?: return null
        val title = artifact["title"] as? String ?: "Saved page"
        val background = if (dark) "#1c1c1e" else "#ffffff"
        val text = if (dark) "#f2f2f7" else "#1c1c1e"
        val muted = if (dark) "#98989f" else "#6c6c70"
        val fill = if (dark) "#2c2c2e" else "#f2f2f7"
        val escaped = title.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
        val items = listOf("Ship the build to testers", "Check the crash list", "Write the release notes")
            .joinToString("") { "<li>$it</li>" }
        val html = "<!doctype html><html><head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
            "<style>body{margin:0;padding:24px 20px;background:$background;color:$text;" +
            "font:17px/1.45 -apple-system,system-ui,sans-serif}h1{font-size:28px;line-height:1.15;margin:0 0 6px}" +
            "p{color:$muted;margin:0 0 20px}ul{list-style:none;padding:0;margin:0}" +
            "li{background:$fill;border-radius:14px;padding:14px 16px;margin:0 0 10px}</style></head>" +
            "<body><h1>$escaped</h1><p>Saved by Aiden in this workspace.</p><ul>$items</ul></body></html>"
        return AidenDemoReply.html(html)
    }

    fun visualDocument(chatId: String, visualId: String, dark: Boolean): String? {
        if (chatId != AidenDemoIds.CHAT_STUDIO_1 || visualId != AidenDemoIds.VISUAL_WEEKLY) return null
        val background = if (dark) "#1c1c1e" else "#ffffff"
        val text = if (dark) "#f2f2f7" else "#1c1c1e"
        val muted = if (dark) "#98989f" else "#6c6c70"
        val bar = if (dark) "#7aa2ff" else "#3d6df2"
        val values = listOf("Mon" to 42, "Tue" to 38, "Wed" to 17, "Thu" to 9, "Fri" to 4)
        val bars = values.mapIndexed { index, (day, value) ->
            val height = value * 3
            "<g transform=\"translate(${index * 58 + 8},0)\">" +
                "<rect y=\"${140 - height}\" width=\"40\" height=\"$height\" rx=\"6\" fill=\"$bar\" onclick=\"ask('$day')\"/>" +
                "<text x=\"20\" y=\"160\" text-anchor=\"middle\">$day</text>" +
                "<text x=\"20\" y=\"${132 - height}\" text-anchor=\"middle\" class=\"v\">$value</text></g>"
        }.joinToString("")
        return "<!doctype html><html><head><meta charset=\"utf-8\">" +
            "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">" +
            "<style>html,body{margin:0;background:$background;color:$text;font:15px/1.4 -apple-system,system-ui,sans-serif}" +
            "main{padding:16px}h2{font-size:17px;margin:0 0 4px}p{color:$muted;margin:0 0 12px}" +
            "svg{width:100%;height:auto;display:block}text{fill:$muted;font-size:12px}.v{fill:$text;font-weight:600}</style></head>" +
            "<body><main id=\"root\"><h2>Upload retries this week</h2><p>Retries per day after the Tuesday fix.</p>" +
            "<svg viewBox=\"0 -16 296 186\">$bars</svg></main><script>" +
            "const post = (m) => { const bridge = window.AidenVisualBridge || (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.aidenVisual); if (bridge) bridge.postMessage(JSON.stringify(m)); };" +
            "function ask(day) { post({ type: \"prompt\", text: \"Why did retries change on \" + day + \"?\" }); }" +
            "const report = () => post({ type: \"resize\", height: Math.ceil(document.getElementById(\"root\").getBoundingClientRect().height) });" +
            "new ResizeObserver(report).observe(document.getElementById(\"root\")); report();" +
            "setTimeout(() => post({ type: \"ready\" }), 400);" +
            "</script></body></html>"
    }

    // MARK: - Scheduled tasks

    private data class TaskFixture(
        val id: String,
        val name: String,
        val enabled: Boolean,
        val schedule: String,
        val mode: String,
        val permission: String,
        val notify: Boolean,
        val running: Boolean,
        val workspaceId: String?,
        val prompt: String?,
        val scriptId: String?,
        val mcpServerIds: List<String>?,
        val lastRunAt: Instant?,
        val lastResult: String?,
        val nextRunAt: Instant?
    )

    private fun taskFixtures(): List<TaskFixture> {
        val result = mutableListOf(
            TaskFixture(
                "task_morning_brief", "Morning brief", true, "0 8 * * 1-5", "llm", "read-only", true, false,
                AidenDemoIds.WORKSPACE_APP, "Summarise yesterday's commits and open reviews.", null, null,
                at(8 * 3600), "success", at(-16 * 3600)
            ),
            TaskFixture(
                "task_backup_notes", "Back up notes", false, "30 23 * * *", "script", "full", false, false,
                AidenDemoIds.WORKSPACE_NOTES, null, AidenDemoContent.backupScriptId(), null,
                at(3 * 86_400), "silent", null
            )
        )
        if (isStudio) {
            result += TaskFixture(
                "task_inbox_triage", "Triage new issues", true, "0 * * * *", "llm", "full", false, true,
                null, "Label new issues and flag anything urgent.", null, listOf("mcp_linear"),
                at(600), "success", at(-3000)
            )
            result += TaskFixture(
                "task_test_sweep", "Nightly test sweep", true, "0 2 * * *", "llm", "read-only", true, false,
                AidenDemoIds.WORKSPACE_APP, "Run the full test suite and summarise any failures.", null, null,
                at(9 * 3600), "error", at(-15 * 3600)
            )
        }
        return result
    }

    fun scheduledTasksPayload(): Map<String, Any?> {
        val created = AidenDemoJson.ts(at(14 * 86_400))
        val updated = AidenDemoJson.ts(at(2 * 86_400))
        val zone = "America/Los_Angeles"
        val tasks = taskFixtures().map { task ->
            val enabled = scheduledTaskEnabled[task.id] ?: task.enabled
            val revisionNumber = scheduledTaskRevisions[task.id] ?: run {
                task.id.substringAfterLast('_').toIntOrNull() ?: 1
            }
            val lastResult = scheduledTaskLastResult[task.id] ?: task.lastResult
            val payload = AidenDemoJson.map(
                "id" to task.id,
                "revision" to "rev_${task.id}_${revisionNumber + 1}",
                "name" to task.name,
                "enabled" to enabled,
                "schedule" to task.schedule,
                "timezone" to zone,
                "mode" to task.mode,
                "permission" to task.permission,
                "notify" to task.notify,
                "running" to task.running,
                "createdAt" to created,
                "updatedAt" to updated
            )
            task.workspaceId?.let { payload["workspaceId"] = it }
            task.prompt?.let { payload["prompt"] = it }
            task.scriptId?.let { payload["scriptId"] = it }
            task.mcpServerIds?.let { payload["mcpServerIds"] = it }
            task.nextRunAt?.let { payload["nextRunAt"] = AidenDemoJson.ts(it) }
            task.lastRunAt?.let { payload["lastRunAt"] = AidenDemoJson.ts(it) }
            lastResult?.let { payload["lastResult"] = it }
            payload
        }
        return AidenDemoJson.map("tasks" to tasks)
    }

    private data class ScheduleRunFixture(
        val id: String,
        val taskId: String,
        val status: String,
        val startedAt: Instant,
        val finishedAt: Instant,
        val summary: String?,
        val errorCode: String?
    )

    private fun runsFor(host: Boolean): Map<String, List<ScheduleRunFixture>> {
        fun run(
            taskId: String,
            index: Int,
            ago: Long,
            status: String,
            summary: String? = null,
            errorCode: String? = null
        ): ScheduleRunFixture {
            val finished = at(ago)
            return ScheduleRunFixture("${taskId}_run_$index", taskId, status, finished.minusSeconds(95), finished, summary, errorCode)
        }
        val result = mutableMapOf(
            "task_morning_brief" to listOf(
                run("task_morning_brief", 3, 8 * 3600, "succeeded", "Four commits landed and two reviews are waiting on you."),
                run("task_morning_brief", 2, 32 * 3600, "failed", "The workspace folder could not be read.", "execution_failed"),
                run("task_morning_brief", 1, 56 * 3600, "succeeded", "A quiet day: one commit, no reviews.")
            ),
            "task_backup_notes" to listOf(run("task_backup_notes", 1, 3 * 86_400, "succeeded"))
        )
        if (host) {
            result["task_inbox_triage"] = listOf(
                run("task_inbox_triage", 3, 600, "succeeded", "Labelled three new issues; one looks urgent."),
                run("task_inbox_triage", 2, 4200, "succeeded", "Labelled one new issue."),
                run("task_inbox_triage", 1, 7800, "succeeded")
            )
            result["task_test_sweep"] = listOf(
                run("task_test_sweep", 2, 9 * 3600, "failed", "Two UI tests timed out on the simulator.", "execution_failed"),
                run("task_test_sweep", 1, 33 * 3600, "succeeded", "All 412 tests passed.")
            )
        }
        return result
    }

    fun scheduledTaskPayload(taskId: String): Map<String, Any?>? {
        val tasks = (scheduledTasksPayload()["tasks"] as? List<*>)?.filterIsInstance<Map<String, Any?>>().orEmpty()
        return tasks.firstOrNull { it["id"] == taskId }
    }

    fun scheduledRunsPayload(taskId: String): Map<String, Any?>? {
        if (scheduledTaskPayload(taskId) == null) return null
        val runs = runsFor(isStudio)[taskId].orEmpty().map { run ->
            val payload = AidenDemoJson.map(
                "id" to run.id,
                "taskId" to run.taskId,
                "status" to run.status,
                "startedAt" to AidenDemoJson.ts(run.startedAt),
                "finishedAt" to AidenDemoJson.ts(run.finishedAt)
            )
            (run.errorCode?.let { run.summary } ?: run.summary)?.let { payload["summary"] = it }
            run.errorCode?.let { payload["errorCode"] = it }
            payload
        }
        return AidenDemoJson.map("runs" to runs)
    }

    fun scheduledTaskAction(taskId: String, action: String): AidenDemoReply? {
        val task = scheduledTaskPayload(taskId) ?: return null
        val currentEnabled = task["enabled"] as? Boolean ?: true
        val next = when (action) {
            "pause" -> false
            "resume" -> true
            else -> return null
        }
        if (currentEnabled != next) {
            scheduledTaskEnabled[taskId] = next
            scheduledTaskRevisions[taskId] = (scheduledTaskRevisions[taskId] ?: 0) + 1
        }
        val updated = scheduledTaskPayload(taskId)?.toMutableMap() ?: return null
        updated["revision"] = "${task["revision"]}_$action"
        return AidenDemoReply.json(updated, status = 202)
    }

    fun scheduledRunNow(taskId: String): Map<String, Any?>? {
        if (scheduledTaskPayload(taskId) == null) return null
        val runId = "${taskId}_run_${now.toEpochMilli()}"
        return AidenDemoJson.map(
            "taskId" to taskId,
            "runId" to runId,
            "status" to "accepted",
            "acceptedAt" to AidenDemoJson.ts(now)
        )
    }

    fun scheduledDelete(taskId: String): AidenDemoReply {
        if (scheduledTaskPayload(taskId) == null) return notFound()
        scheduledTaskEnabled[taskId] = false
        return AidenDemoReply.empty(204)
    }

    fun scheduledSettingsPayload(): Map<String, Any?> = AidenDemoJson.map(
        "revision" to "rev_settings_$scheduleSettingsRevision",
        "enabled" to scheduleSettingsEnabled,
        "defaultMode" to "llm",
        "defaultPermission" to "read-only",
        "defaultMcpEnabled" to false,
        "defaultNotify" to scheduleSettingsDefaultNotify,
        "defaultTimezone" to "America/Los_Angeles"
    )

    fun updateScheduledSettings(body: JsonObject?): Map<String, Any?> {
        body?.booleanValue("enabled")?.let { if (it != scheduleSettingsEnabled) { scheduleSettingsEnabled = it; scheduleSettingsRevision++ } }
        body?.booleanValue("defaultNotify")?.let { if (it != scheduleSettingsDefaultNotify) { scheduleSettingsDefaultNotify = it; scheduleSettingsRevision++ } }
        return scheduledSettingsPayload()
    }

    fun scheduledNotificationsPayload(sinceMillis: Long?): Map<String, Any?> {
        val names = taskFixtures().associate { it.id to it.name }
        val notify = taskFixtures().associate { it.id to (scheduledTaskEnabled[it.id] ?: it.enabled) }
        val items = runsFor(isStudio).values.flatten()
            .filter { run -> sinceMillis == null || run.finishedAt.toEpochMilli() >= sinceMillis }
            .sortedByDescending { it.finishedAt }
            .take(100)
            .map { run ->
                val payload = AidenDemoJson.map(
                    "id" to run.id,
                    "taskId" to run.taskId,
                    "taskName" to (names[run.taskId] ?: ""),
                    "status" to run.status,
                    "startedAt" to AidenDemoJson.ts(run.startedAt),
                    "finishedAt" to AidenDemoJson.ts(run.finishedAt),
                    "notify" to (notify[run.taskId] ?: false)
                )
                run.summary?.let { payload["summary"] = it }
                run.errorCode?.let { payload["errorCode"] = it }
                payload
            }
        return AidenDemoJson.map("notifications" to items, "now" to now.toEpochMilli())
    }

    // MARK: - Bots

    fun botListPayload(): Map<String, Any?> {
        val payload = AidenDemoJson.map(
            "bots" to bots.values.map { it.summaryPayload() },
            "maxBots" to 256
        )
        if (scenario == AidenDemoScenario.BOT_UX) {
            payload["messaging"] = AidenDemoJson.map("enabled" to true)
        }
        return payload
    }

    fun botPayload(botId: String): Map<String, Any?>? = bots[botId]?.detailPayload(scenario)

    fun botSessionPayload(botId: String): Map<String, Any?>? = bots[botId]?.sessionPayload()

    fun botConversationsPayload(query: String?, botIdFilter: String?): Map<String, Any?> {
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

    fun botCreateChatPayload(botId: String): Map<String, Any?>? {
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

    fun botRoutinesPayload(botId: String): Map<String, Any?>? =
        bots[botId]?.routinesPayload()

    fun botRoutinePayload(botId: String, routineId: String): Map<String, Any?>? =
        bots[botId]?.routines?.firstOrNull { it["id"] == routineId }?.let { routine -> routine.mapValues { it.value } }

    fun updateBotRoutine(botId: String, routineId: String, body: JsonObject?): AidenDemoReply? {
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

    fun createBotRoutine(botId: String, body: JsonObject?): AidenDemoReply? {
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

    fun deleteBotRoutine(botId: String, routineId: String): Boolean {
        val bot = bots[botId] ?: return false
        return bot.routines.removeAll { it["id"] == routineId }
    }

    fun botMemoryPayload(botId: String): Map<String, Any?>? = bots[botId]?.memoryPayload()

    fun editBotMemory(botId: String, body: JsonObject?, idempotencyKey: String?): AidenDemoReply {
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

    fun botOpenWorkPayload(botId: String): Map<String, Any?>? = bots[botId]?.openWorkPayload()

    fun botOpenWorkEvidence(botId: String, itemId: String, kind: String): AidenDemoReply {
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

    fun mutateBotOpenWork(botId: String, body: JsonObject?): AidenDemoReply {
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

    fun botWatchesPayload(botId: String): Map<String, Any?>? {
        val bot = bots[botId] ?: return null
        return AidenDemoJson.map(
            "supported" to true,
            "templates" to watchTemplatesPayload(),
            "watches" to bot.watches
        )
    }

    private fun watchTemplatesPayload(): List<Map<String, Any?>> = listOf(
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

    fun botWatchSourcesPayload(): Map<String, Any?> = AidenDemoJson.map(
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

    fun botWatchPayload(botId: String, id: String): Map<String, Any?>? =
        bots[botId]?.watches?.firstOrNull { it["id"] == id }

    fun saveBotWatch(botId: String, id: String?, body: JsonObject?): AidenDemoReply {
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

    fun setBotWatchEnabled(botId: String, id: String, body: JsonObject?): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        val watch = bot.watches.firstOrNull { it["id"] == id } ?: return notFound()
        body?.booleanValue("enabled")?.let { watch["enabled"] = it }
        watch["revision"] = (watch["revision"] as? String)?.toLongOrNull()?.plus(1)?.toString() ?: now.toEpochMilli().toString()
        watch["state"] = if (body?.booleanValue("enabled") == false) "paused" else "unchanged"
        return AidenDemoReply.json(watch)
    }

    fun deleteBotWatch(botId: String, id: String): AidenDemoReply {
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

    fun testBotWatch(botId: String, body: JsonObject?): AidenDemoReply {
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

    fun runBotWatch(botId: String, id: String, body: JsonObject?): AidenDemoReply {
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

    fun botPeersPayload(botId: String): Map<String, Any?>? = bots[botId]?.peerSettingsPayload()

    fun botPeerCatalogPayload(botId: String): Map<String, Any?>? {
        val bot = bots[botId] ?: return null
        val peer = bots.values.firstOrNull { it.id != bot.id } ?: return null
        return bot.peerCatalogPayload(peer)
    }

    fun mutateBotPeers(botId: String, body: JsonObject?): AidenDemoReply {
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

    fun botPeerExchangesPayload(botId: String): Map<String, Any?>? = bots[botId]?.peerExchangesPayload()

    fun botPeerExchangeDetail(botId: String, exchangeId: String): AidenDemoReply {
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

    fun stopBotPeerExchange(botId: String, exchangeId: String, body: JsonObject?): AidenDemoReply {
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

    fun botPeerEvidence(botId: String, exchangeId: String, kind: String): AidenDemoReply {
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

    fun botAllowedPayload(botId: String): Map<String, Any?>? {
        val bot = bots[botId] ?: return null
        return AidenDemoJson.map("botId" to bot.id, "entries" to bot.allowed)
    }

    fun removeBotAllowed(botId: String, entryId: String): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        bot.allowed.removeAll { it["id"] == entryId }
        return AidenDemoReply.json(AidenDemoJson.map("botId" to bot.id, "entries" to bot.allowed))
    }

    fun botCapabilityCatalogPayload(): Map<String, Any?> = AidenDemoJson.map(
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

    fun botPresetsPayload(): Map<String, Any?> {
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

    fun createBotFromPreset(body: JsonObject?): AidenDemoReply {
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

    fun routineNotificationsPayload(sinceMillis: Long?): Map<String, Any?> {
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

    fun botRoutineSuggestionsPayload(): Map<String, Any?> = AidenDemoJson.map("suggestions" to emptyList<Any?>())

    fun respondRoutineProposal(botId: String, proposalId: String, body: JsonObject?): AidenDemoReply {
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

    fun respondBotApproval(waitId: String, body: JsonObject?): AidenDemoReply {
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

    fun respondBotHandoff(botId: String, waitId: String, body: JsonObject?): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        if (bot.handoff?.get("waitId") == waitId) bot.handoff = null
        return AidenDemoReply.json(AidenDemoJson.map("waitId" to waitId))
    }

    fun respondBotPlan(botId: String, planId: String, body: JsonObject?): AidenDemoReply {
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

    fun respondBotAnswerQuestion(botId: String, waitId: String, body: JsonObject?): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        if (bot.question?.get("waitId") == waitId) bot.question = null
        if (body == null) return invalidRequest("Missing answer")
        return AidenDemoReply.json(AidenDemoJson.map("waitId" to waitId))
    }

    fun botSessionControl(botId: String, action: String): AidenDemoReply {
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

    fun sendBotMessage(botId: String, body: JsonObject?, idempotencyKey: String?): AidenDemoReply {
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

    fun updateBotIdentity(botId: String, body: JsonObject?): AidenDemoReply? {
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

    fun setBotRoutineModel(botId: String, routineId: String, body: JsonObject?): AidenDemoReply {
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

    fun botRoutineModelSettings(botId: String, routineId: String): Map<String, Any?>? {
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

    fun botRoutineModelCatalog(): Map<String, Any?> = AidenDemoJson.map(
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

    fun botRoutineModelRuns(): List<Map<String, Any?>> = listOf(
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

    fun botRoutineResumeStatus(): Map<String, Any?> = AidenDemoJson.map(
        "requiresUnknownCostAcknowledgement" to false
    )

    fun respondBotSettingsChange(botId: String, changeId: String, body: JsonObject?): AidenDemoReply {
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

    fun respondBotSkillProposal(botId: String, proposalId: String, body: JsonObject?): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        val decision = body?.stringValue("decision") ?: "dismiss"
        val status = if (decision == "add") "added" else "dismissed"
        bot.entries.firstOrNull { it["proposalId"] == proposalId }?.let { entry ->
            entry["status"] = status
        }
        return AidenDemoReply.json(AidenDemoJson.map("proposalId" to proposalId, "status" to status))
    }

    fun respondBotLesson(botId: String, lessonId: String, body: JsonObject?): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        val decision = body?.stringValue("decision") ?: "dismiss"
        val status = if (decision == "keep") "active" else "dismissed"
        bot.entries.firstOrNull { it["lessonId"] == lessonId }?.let { entry ->
            entry["status"] = status
        }
        return AidenDemoReply.json(AidenDemoJson.map("lessonId" to lessonId, "status" to status))
    }

    fun removeBotLessonResponse(botId: String, lessonId: String): AidenDemoReply {
        val bot = bots[botId] ?: return notFound()
        bot.entries.firstOrNull { it["lessonId"] == lessonId }?.let { it["status"] = "retired" }
        return AidenDemoReply.json(AidenDemoJson.map("lessonId" to lessonId, "status" to "retired"))
    }

    fun undoBotLearningResponse(changeId: String): Map<String, Any?> = AidenDemoJson.map(
        "changeId" to changeId,
        "undone" to true
    )

    fun approvalModePayload(): Map<String, Any?> = AidenDemoJson.map(
        "mode" to "ask",
        "autoAvailable" to true
    )

    fun approvalRulesPayload(): Map<String, Any?> = AidenDemoJson.map(
        "rows" to listOf(
            AidenDemoJson.map(
                "ref" to AidenDemoJson.map("source" to "rule", "id" to "rule_demo_01"),
                "group" to "allow", "title" to "github.com", "kind" to "Site",
                "scope" to AidenDemoJson.map("kind" to "mac"),
                "decisions" to listOf("allow", "ask", "block")
            ),
            AidenDemoJson.map(
                "ref" to AidenDemoJson.map("source" to "rule", "id" to "rule_demo_02"),
                "group" to "block", "title" to "Send email", "kind" to "Tool",
                "scope" to AidenDemoJson.map("kind" to "workspace", "label" to "Docs"),
                "decisions" to listOf("allow", "ask", "block")
            ),
            AidenDemoJson.map(
                "ref" to AidenDemoJson.map("source" to "rule", "id" to "rule_demo_03"),
                "group" to "ask", "title" to "When a Bot wants to post in public channels",
                "kind" to "When a Bot wants to",
                "scope" to AidenDemoJson.map("kind" to "mac"),
                "decisions" to listOf("ask", "block"),
                "handOff" to AidenDemoJson.map("on" to true)
            ),
            AidenDemoJson.map(
                "ref" to AidenDemoJson.map(
                    "source" to "workspace-mac",
                    "workspaceId" to AidenDemoIds.WORKSPACE_APP,
                    "grant" to "shell"
                ),
                "group" to "mac", "title" to "Run commands", "kind" to "Mac",
                "scope" to AidenDemoJson.map("kind" to "workspace", "label" to "Aiden Agent"),
                "decisions" to emptyList<String>()
            )
        )
    )

    fun approvalRulePickerPayload(): Map<String, Any?> = AidenDemoJson.map(
        "options" to listOf(
            AidenDemoJson.map(
                "target" to AidenDemoJson.map("kind" to "tool", "tool" to "send_email"),
                "label" to "Send email",
                "group" to "Aiden"
            ),
            AidenDemoJson.map(
                "target" to AidenDemoJson.map("kind" to "tool", "tool" to "run_command"),
                "label" to "Run commands",
                "group" to "Aiden"
            ),
            AidenDemoJson.map(
                "target" to AidenDemoJson.map("kind" to "connector", "serverId" to "calendar"),
                "label" to "Calendar",
                "group" to "Connected apps",
                "description" to "Every tool of this app"
            )
        )
    )

    // MARK: - Git

    private val gitReviewPath = "Sources/Upload/Uploader.swift"
    private val gitNotesPath = "docs/release-notes.md"

    private fun gitReviewFiles(): List<Map<String, Any?>> = listOf(
        AidenDemoJson.map(
            "id" to AidenDemoContent.fileId(gitReviewPath),
            "displayPath" to gitReviewPath,
            "status" to "modified",
            "staged" to false,
            "additions" to 12,
            "deletions" to 4
        ),
        AidenDemoJson.map(
            "id" to AidenDemoContent.fileId(gitNotesPath),
            "displayPath" to gitNotesPath,
            "status" to "added",
            "staged" to true,
            "additions" to 18,
            "deletions" to 0
        )
    )

    private fun gitDiffPaylod(fileId: String?): Map<String, Any?> {
        val path = when (fileId) {
            AidenDemoContent.fileId(gitNotesPath) -> gitNotesPath
            else -> gitReviewPath
        }
        val diff = if (path == gitNotesPath) {
            "@@ -0,0 +1,18 @@\n+# Release notes\n+\n+## Upload retry\n+\n+Uploads that drop on a weak connection now try again\n+up to three times before they stop."
        } else {
            "@@ -38,9 +38,17 @@ final class Uploader {\n     func upload(_ chunk: Chunk) async throws {\n-        try await send(chunk)\n+        for attempt in 1...3 {\n+            try await send(chunk)\n+        }\n     }"
        }
        return AidenDemoJson.map(
            "kind" to "diff",
            "displayPath" to path,
            "truncated" to false,
            "diff" to diff
        )
    }

    private fun gitEnvelope(
        operation: String,
        result: Map<String, Any?>,
        snapshotId: String = "snap_demo_01",
        capability: Boolean = true
    ): Map<String, Any?> {
        val payload = AidenDemoJson.map(
            "operationId" to "op_$operation",
            "status" to "snapshot",
            "snapshotId" to snapshotId,
            "result" to result
        )
        if (capability) payload["capability"] = AidenDemoJson.map("allowed" to true)
        return payload
    }

    fun gitReviewPayload(): Map<String, Any?> = gitEnvelope(
        "review_01",
        AidenDemoJson.map(
            "kind" to "review",
            "branch" to "feature/mobile",
            "uncommitted" to 2,
            "files" to gitReviewFiles()
        )
    )

    fun gitBranchesPayload(): Map<String, Any?> = gitEnvelope(
        "branches_01",
        AidenDemoJson.map(
            "kind" to "branches",
            "current" to "feature/mobile",
            "branches" to listOf("main", "feature/mobile", "fix/upload-retry")
        )
    )

    fun gitPushCapabilityPayload(): Map<String, Any?> = gitEnvelope(
        "push_01",
        AidenDemoJson.map(
            "kind" to "push-capability",
            "allowed" to true,
            "remote" to "origin",
            "branch" to "feature/mobile"
        )
    )

    fun gitWorktreesPayload(): Map<String, Any?> = AidenDemoJson.map(
        "operationId" to "op_worktrees_01",
        "status" to "snapshot",
        "result" to AidenDemoJson.map(
            "kind" to "worktrees",
            "worktrees" to listOf(
                AidenDemoJson.map(
                    "id" to AidenDemoIds.WORKSPACE_APP, "name" to "Aiden Agent",
                    "branch" to "feature/mobile", "managed" to false
                ),
                AidenDemoJson.map(
                    "id" to AidenDemoIds.WORKSPACE_UPLOAD_RETRY, "name" to "Upload retry",
                    "branch" to "fix/upload-retry", "managed" to true
                )
            )
        )
    )

    fun gitDiffPayload(fileId: String?): Map<String, Any?> =
        gitEnvelope("diff_01", gitDiffPaylod(fileId), capability = false)

    fun gitMutationPayload(operation: String, message: String, branch: String? = "feature/mobile", extra: Map<String, Any?> = emptyMap()): Map<String, Any?> {
        val result = AidenDemoJson.map("kind" to "mutation", "message" to message)
        branch?.let { result["branch"] = it }
        for ((key, value) in extra) result[key] = value
        return AidenDemoJson.map(
            "operationId" to "op_$operation",
            "status" to "succeeded",
            "result" to result
        )
    }

    fun gitComparePayload(baseRef: String?): Map<String, Any?> {
        val base = baseRef?.takeIf { it.isNotBlank() } ?: "main"
        val comparison = "cmp_demo_01"
        return AidenDemoJson.map(
            "operationId" to "op_compare_01",
            "status" to "snapshot",
            "snapshotId" to comparison,
            "result" to AidenDemoJson.map(
                "kind" to "comparison",
                "comparisonId" to comparison,
                "base" to base,
                "head" to "feature/mobile",
                "files" to listOf(
                    AidenDemoJson.map(
                        "id" to AidenDemoContent.fileId(gitReviewPath),
                        "displayPath" to gitReviewPath,
                        "status" to "modified",
                        "additions" to 12,
                        "deletions" to 4
                    ),
                    AidenDemoJson.map(
                        "id" to AidenDemoContent.fileId(gitNotesPath),
                        "displayPath" to gitNotesPath,
                        "status" to "added",
                        "additions" to 18,
                        "deletions" to 0
                    )
                )
            )
        )
    }

    fun gitComparisonDiffPayload(fileId: String?): Map<String, Any?> = AidenDemoJson.map(
        "operationId" to "op_comparison_diff_01",
        "status" to "snapshot",
        "snapshotId" to "cmp_demo_01",
        "result" to gitDiffPaylod(fileId)
    )

    // MARK: - Files

    private data class DemoFile(val path: String, val kind: String, val content: String?)

    private fun demoFileTree(workspaceId: String): List<DemoFile> = when (workspaceId) {
        AidenDemoIds.WORKSPACE_APP -> listOf(
            DemoFile("README.md", "file", workspaceFiles[workspaceId]?.get("README.md")),
            DemoFile("Sources", "directory", null),
            DemoFile("Sources/Upload", "directory", null),
            DemoFile("Sources/Upload/Uploader.swift", "file", workspaceFiles[workspaceId]?.get("Sources/Upload/Uploader.swift")),
            DemoFile("docs", "directory", null),
            DemoFile("docs/release-notes.md", "file", workspaceFiles[workspaceId]?.get("docs/release-notes.md"))
        )
        AidenDemoIds.WORKSPACE_NOTES -> listOf(
            DemoFile("Reading list.md", "file", workspaceFiles[workspaceId]?.get("Reading list.md"))
        )
        else -> emptyList()
    }

    private fun fileEntryId(path: String): String = AidenDemoContent.fileId(path)

    fun workspaceFilesFull(workspaceId: String): Map<String, Any?>? {
        if (workspacePayload(workspaceId) == null) return null
        val entries = demoFileTree(workspaceId).map { file ->
            val payload = AidenDemoJson.map(
                "id" to fileEntryId(file.path),
                "displayPath" to file.path,
                "name" to file.path.substringAfterLast('/'),
                "kind" to file.kind
            )
            file.content?.let {
                payload["size"] = it.length
                payload["language"] = if (file.path.endsWith(".swift")) "swift" else if (file.path.endsWith(".md")) "markdown" else ""
            }
            payload
        }
        return AidenDemoJson.map(
            "snapshotId" to "file_snapshot_demo_01",
            "entries" to entries,
            "truncated" to false,
            "maxEntries" to 4_000,
            "maxDepth" to 20
        )
    }

    fun workspaceFilesPage(workspaceId: String, directoryId: String?, cursor: String?): Map<String, Any?>? {
        if (workspacePayload(workspaceId) == null) return null
        val tree = demoFileTree(workspaceId)
        val directoryPath = when (directoryId) {
            null -> ""
            else -> tree.firstOrNull { fileEntryId(it.path) == directoryId && it.kind == "directory" }?.path ?: return null
        }
        if (cursor != null) {
            // One page holds every direct child for the demo tree.
            return null
        }
        val entries = tree.filter { file ->
            file.path != directoryPath &&
                file.path.substringBeforeLast('/', "") == directoryPath
        }.map { file ->
            val payload = AidenDemoJson.map(
                "id" to fileEntryId(file.path),
                "displayPath" to file.path,
                "name" to file.path.substringAfterLast('/'),
                "kind" to file.kind
            )
            file.content?.let {
                payload["size"] = it.length
                payload["language"] = if (file.path.endsWith(".swift")) "swift" else if (file.path.endsWith(".md")) "markdown" else ""
            }
            payload
        }
        return AidenDemoJson.map(
            "snapshotId" to "file_snapshot_demo_01",
            "entries" to entries,
            "truncated" to false,
            "maxEntries" to 4_000,
            "maxDepth" to 20,
            "directoryPath" to directoryPath
        )
    }

    fun workspaceFileDocument(workspaceId: String, fileId: String): AidenDemoReply {
        val tree = demoFileTree(workspaceId)
        val file = tree.firstOrNull { fileEntryId(it.path) == fileId && it.kind == "file" } ?: return notFound()
        val version = "sha256:" + AidenDemoContent.base64Url(AidenDemoContent.sha256(file.content.orEmpty()))
        return AidenDemoReply.json(
            AidenDemoJson.map(
                "id" to fileEntryId(file.path),
                "displayPath" to file.path,
                "content" to (file.content ?: ""),
                "version" to version,
                "truncated" to false
            )
        )
    }

    fun workspaceFileByPath(workspaceId: String, path: String): AidenDemoReply {
        val tree = demoFileTree(workspaceId)
        val file = tree.firstOrNull { it.path == path && it.kind == "file" } ?: return notFound()
        return workspaceFileDocument(workspaceId, fileEntryId(file.path))
    }

    fun writeWorkspaceFile(workspaceId: String, fileId: String, body: JsonObject?): AidenDemoReply {
        val tree = demoFileTree(workspaceId)
        val file = tree.firstOrNull { fileEntryId(it.path) == fileId && it.kind == "file" } ?: return notFound()
        val content = body?.stringValue("content") ?: return invalidRequest("Missing content")
        workspaceFiles.getOrPut(workspaceId) { linkedMapOf() }[file.path] = content
        val version = "sha256:" + AidenDemoContent.base64Url(AidenDemoContent.sha256(content))
        return AidenDemoReply.json(
            AidenDemoJson.map(
                "id" to fileEntryId(file.path),
                "displayPath" to file.path,
                "content" to content,
                "version" to version,
                "truncated" to false
            )
        )
    }

    // MARK: - Settings helpers

    fun readAloudStatusPayload(chatId: String?): Map<String, Any?> = AidenDemoJson.map(
        "enabled" to true,
        "ready" to true,
        "settingsRevision" to "read_aloud_settings_1",
        "source" to chatId?.let { id ->
            AidenDemoJson.map(
                "chatId" to id,
                "messageId" to "message_${id}_assistant",
                "sourceRevision" to "read_aloud_source_1"
            )
        },
        "job" to JsonNull
    ).let { payload ->
        if (payload["source"] == null) payload.remove("source")
        payload
    }

    fun speechStatusPayload(): Map<String, Any?> = AidenDemoJson.map(
        "engine" to AidenDemoJson.map("ready" to true, "error" to JsonNull),
        "selectedModelId" to selectedSpeechModelId,
        "models" to listOf(
            AidenDemoJson.map(
                "id" to "parakeet-v3",
                "name" to "Parakeet TDT 0.6B v3",
                "description" to "Fast and accurate across 25 European languages.",
                "sizeLabel" to "487 MB",
                "languagesLabel" to "25 languages",
                "recommended" to true,
                "installed" to true
            ),
            AidenDemoJson.map(
                "id" to "whisper-turbo",
                "name" to "Whisper Large v3 Turbo",
                "description" to "Broadest language coverage. Slower than the others.",
                "sizeLabel" to "564 MB",
                "languagesLabel" to "99 languages",
                "recommended" to false,
                "installed" to false
            )
        ),
        "input" to AidenDemoJson.map(
            "encoding" to "pcm_s16le",
            "sampleRate" to 16_000,
            "channels" to 1,
            "maximumSeconds" to 60,
            "partialResults" to false
        )
    )

    // MARK: - Live voice

    fun liveVoiceStatusPayload(): Map<String, Any?> = AidenDemoJson.map(
        "available" to true,
        "camera" to true,
        "maxDurationSeconds" to 900
    )

    fun liveVoiceStartPayload(): Map<String, Any?> = AidenDemoJson.map(
        "sessionId" to AidenDemoIds.LIVE_VOICE_SESSION_ID,
        "input" to AidenDemoJson.map(
            "encoding" to "pcm_s16le",
            "sampleRate" to 16_000,
            "channels" to 1,
            "chunkMs" to 40,
            "maxBytesPerPost" to 12800
        ),
        "output" to AidenDemoJson.map(
            "encoding" to "pcm_s16le",
            "sampleRate" to 24_000,
            "channels" to 1
        ),
        "camera" to true,
        "maxDurationSeconds" to 900
    )

    fun notFound(): AidenDemoReply =
        AidenDemoReply.json(errorEnvelope("not_found", "The Mac does not serve that path.", "request_demo_not_found", false), status = 404)

    fun invalidRequest(message: String): AidenDemoReply =
        AidenDemoReply.json(errorEnvelope("invalid_request", message, "request_demo_invalid", false), status = 400)

    fun errorEnvelope(code: String, message: String, requestId: String, retryable: Boolean): Map<String, Any?> =
        AidenDemoJson.map(
            "error" to AidenDemoJson.map(
                "code" to code,
                "message" to message,
                "requestId" to requestId,
                "retryable" to retryable
            )
        )
}

internal data class AidenDemoChatSelection(
    val providerId: String?,
    val modelId: String?,
    val thinkingLevel: String?
)

internal data class AidenDemoTurn(
    val number: Int,
    val chatId: String,
    val text: String,
    val providerId: String?,
    val modelId: String?,
    val thinkingLevel: String?,
    val savesSelection: Boolean,
    val at: Instant
) {
    val turnId: String get() = "turn_demo_$number"
    val streamId: String get() = "stream_demo_$number"
    val userMessageId: String get() = "message_demo_${number}_user"
    val replyMessageId: String get() = "message_demo_${number}_assistant"
}
