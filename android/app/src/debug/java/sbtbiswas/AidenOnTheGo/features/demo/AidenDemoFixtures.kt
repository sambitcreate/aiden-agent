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
        "runs:observe", "runs:control", "runs:prompt-snapshot", "inbox:events",
        "simulators:mobile",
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
        if (scenario == AidenDemoScenario.LIVE_VOICE || scenario == AidenDemoScenario.FULL) {
            add("live:voice")
        }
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

    internal fun at(secondsAgo: Long): Instant = now.minusSeconds(secondsAgo)

    internal fun buildRows(): List<AidenDemoChatRow> {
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

    internal fun buildBots() {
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

    internal fun uxEntries(): List<MutableMap<String, Any?>> {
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

    internal fun seedMemory(bot: AidenDemoBotState, memoryTexts: List<String>, userTexts: List<String>) {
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

    internal fun seedOpenWork(bot: AidenDemoBotState, running: Boolean) {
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

    internal fun seedWatches(bot: AidenDemoBotState) {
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

    internal fun seedAllowed(bot: AidenDemoBotState) {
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

    internal fun routine(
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

    internal fun botApprovalPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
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

    internal fun activePlanPayload(): MutableMap<String, Any?> = AidenDemoJson.map(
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

    internal fun seedFiles() {
        workspaceFiles[AidenDemoIds.WORKSPACE_APP] = linkedMapOf(
            "README.md" to "# Aiden Agent\n\nA private desktop agent.\n",
            "docs/release-notes.md" to "# Release notes\n\n## Upload retry\n\nUploads retry a timed-out chunk.\n",
            "Sources/Upload/Uploader.swift" to "final class Uploader {\n    func upload() async throws {}\n}\n"
        )
        workspaceFiles[AidenDemoIds.WORKSPACE_NOTES] = linkedMapOf(
            "Reading list.md" to "# Reading list\n\n- The Design of Everyday Things\n- The Pragmatic Programmer\n"
        )
    }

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
