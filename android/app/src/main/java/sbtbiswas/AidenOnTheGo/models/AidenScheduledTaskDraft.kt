package sbtbiswas.AidenOnTheGo.models

import kotlinx.coroutines.CancellationException
import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.Serializable
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteFailureClassification
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteFailurePolicy
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import java.util.Locale
import java.util.UUID

@Serializable
data class AidenScheduledScript(
    val id: String,
    val name: String
)

@Serializable
data class AidenScheduledMcpServer(
    val id: String,
    val name: String
)

data class AidenScheduledBot(
    val id: String,
    val name: String
)

/**
 * The request body shared by `POST /scheduled-tasks` and
 * `PATCH /scheduled-tasks/{id}`. Optional fields are omitted from JSON when
 * unset, matching the iOS client and the host's closed mutation schema.
 */
@Serializable
data class AidenScheduledTaskMutation(
    val name: String,
    val schedule: String,
    val timezone: String,
    val mode: AidenScheduledTaskMode,
    val permission: AidenScheduledTaskPermission,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val workspaceId: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val botId: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val providerId: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val modelId: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val mcpServerIds: List<String>? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val scriptId: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val prompt: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val preScript: String? = null,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val postScript: String? = null,
    val notify: Boolean = true,
    @OptIn(ExperimentalSerializationApi::class)
    @EncodeDefault(EncodeDefault.Mode.NEVER)
    val enabled: Boolean = true,
    val confirmedForeground: Boolean = true
)

/** Transport boundary for the scheduled-task editor; easy to fake in JVM tests. */
interface AidenScheduledTaskMutationTransport {
    suspend fun createTask(
        mutation: AidenScheduledTaskMutation,
        idempotencyKey: String = UUID.randomUUID().toString()
    ): AidenScheduledTask

    suspend fun updateTask(
        id: String,
        revision: String,
        mutation: AidenScheduledTaskMutation,
        idempotencyKey: String = UUID.randomUUID().toString()
    ): AidenScheduledTask

    /** Optional server preview. Returning null falls back to local cron evaluation. */
    suspend fun previewSchedule(cron: String, timezone: String, count: Int = 3): List<Instant>? = null

    /** Optional scripts inventory; null means the host did not provide it. */
    suspend fun loadScripts(workspaceId: String?): List<AidenScheduledScript>? = null

    /** Optional enabled MCP server inventory; null means the host did not provide it. */
    suspend fun loadMcpServers(): List<AidenScheduledMcpServer>? = null
}

enum class AidenScheduledTaskDraftIssue(val message: String) {
    NAME_REQUIRED("Name is required."),
    SCHEDULE_REQUIRED("Schedule is required."),
    TIMEZONE_REQUIRED("Timezone is required."),
    MCP_INVENTORY_REQUIRED("Refresh the enabled connectors before reviewing this legacy task."),
    PROMPT_REQUIRED("Prompt is required."),
    TOO_MANY_CONNECTORS("Choose no more than 16 connectors."),
    CONNECTORS_REQUIRE_FULL("Connector access requires Full permission."),
    CONNECTORS_REQUIRE_NO_WORKSPACE("Connector access is available only without a workspace binding."),
    SCRIPT_REQUIRED("Choose a script from Aiden Agent."),
    SCRIPT_REQUIRES_FULL("Script tasks require Full permission."),
    CONNECTOR_SCOPE_REFRESH("Refresh the enabled connectors before reviewing connector access."),
    UNAVAILABLE_CONNECTORS("Remove unavailable connectors before reviewing this task.")
}

/** iOS's legacy full/no-workspace inheritance check, shared with extension properties below. */
val AidenScheduledTask.usesLegacyInheritedMcpAccess: Boolean
    get() = mode == AidenScheduledTaskMode.LLM &&
        permission == AidenScheduledTaskPermission.FULL &&
        workspaceId == null &&
        mcpServerIds == null

val AidenScheduledTask.mcpAccessSummary: String?
    get() {
        if (mode != AidenScheduledTaskMode.LLM) return null
        if (usesLegacyInheritedMcpAccess) return "All enabled connectors (legacy)"
        val ids = mcpServerIds.orEmpty()
        if (ids.isEmpty()) return "No connectors"
        return "${ids.size} selected"
    }

fun AidenScheduledTask.canBeginEdit(hasCurrentMcpInventory: Boolean): Boolean =
    !usesLegacyInheritedMcpAccess || hasCurrentMcpInventory

/**
 * Draft state for creating or editing a scheduled task. Validation order and
 * messages mirror `AidenScheduledTaskDraft` in the iOS app.
 */
data class AidenScheduledTaskDraft(
    var name: String = "",
    var prompt: String = "",
    var cadence: AidenScheduledCadence = AidenScheduledCadence(),
    var timezone: String = ZoneId.systemDefault().id,
    var mode: AidenScheduledTaskMode = AidenScheduledTaskMode.LLM,
    var permission: AidenScheduledTaskPermission = AidenScheduledTaskPermission.READ_ONLY,
    var workspaceId: String? = null,
    var botId: String? = null,
    var providerId: String? = null,
    var modelId: String? = null,
    var mcpServerIds: Set<String> = emptySet(),
    var scriptId: String? = null,
    var preScript: String? = null,
    var postScript: String? = null,
    var notify: Boolean = true,
    var enabled: Boolean = true,
    val hasResolvedMcpScope: Boolean = true
) {
    val schedule: String get() = cadence.cronExpression

    val summary: String get() = AidenScheduledTaskPresentation.cadence(schedule)

    fun setSchedule(cron: String) {
        cadence = AidenScheduledCadence.parse(cron)
    }

    fun nextRunInstants(count: Int = 3, from: Instant = Instant.now()): List<Instant> =
        nextRunInstants(schedule, timezone, count, from)

    val validationIssue: AidenScheduledTaskDraftIssue?
        get() {
            if (name.trim().isEmpty()) return AidenScheduledTaskDraftIssue.NAME_REQUIRED
            if (schedule.trim().isEmpty()) return AidenScheduledTaskDraftIssue.SCHEDULE_REQUIRED
            if (timezone.trim().isEmpty()) return AidenScheduledTaskDraftIssue.TIMEZONE_REQUIRED
            if (mode == AidenScheduledTaskMode.LLM && !hasResolvedMcpScope) {
                return AidenScheduledTaskDraftIssue.MCP_INVENTORY_REQUIRED
            }
            if (mode == AidenScheduledTaskMode.LLM && prompt.trim().isEmpty()) {
                return AidenScheduledTaskDraftIssue.PROMPT_REQUIRED
            }
            if (mode == AidenScheduledTaskMode.LLM && mcpServerIds.size > maximumMcpServerCount) {
                return AidenScheduledTaskDraftIssue.TOO_MANY_CONNECTORS
            }
            if (mode == AidenScheduledTaskMode.LLM && mcpServerIds.isNotEmpty() && permission != AidenScheduledTaskPermission.FULL) {
                return AidenScheduledTaskDraftIssue.CONNECTORS_REQUIRE_FULL
            }
            if (mode == AidenScheduledTaskMode.LLM && mcpServerIds.isNotEmpty() && workspaceId != null) {
                return AidenScheduledTaskDraftIssue.CONNECTORS_REQUIRE_NO_WORKSPACE
            }
            if (mode == AidenScheduledTaskMode.SCRIPT && scriptId == null) {
                return AidenScheduledTaskDraftIssue.SCRIPT_REQUIRED
            }
            if (mode == AidenScheduledTaskMode.SCRIPT && permission != AidenScheduledTaskPermission.FULL) {
                return AidenScheduledTaskDraftIssue.SCRIPT_REQUIRES_FULL
            }
            return null
        }

    val validationMessage: String? get() = validationIssue?.message

    fun reviewValidationIssue(
        replacing: AidenScheduledTask?,
        currentMcpServers: List<AidenScheduledMcpServer>?
    ): AidenScheduledTaskDraftIssue? {
        if (replacing?.usesLegacyInheritedMcpAccess == true && currentMcpServers == null) {
            return AidenScheduledTaskDraftIssue.MCP_INVENTORY_REQUIRED
        }
        validationIssue?.let { return it }
        if (mode != AidenScheduledTaskMode.LLM || mcpServerIds.isEmpty()) return null
        val servers = currentMcpServers ?: return AidenScheduledTaskDraftIssue.CONNECTOR_SCOPE_REFRESH
        val availableIds = servers.mapTo(mutableSetOf()) { it.id }
        if (!availableIds.containsAll(mcpServerIds)) {
            return AidenScheduledTaskDraftIssue.UNAVAILABLE_CONNECTORS
        }
        return null
    }

    fun reviewValidationMessage(
        replacing: AidenScheduledTask?,
        currentMcpServers: List<AidenScheduledMcpServer>?
    ): String? = reviewValidationIssue(replacing, currentMcpServers)?.message

    /** Selects or clears one connector, preserving iOS's Full + no-workspace narrowing. */
    fun setMcpServer(id: String, selected: Boolean): Boolean {
        return if (selected) {
            if (!mcpServerIds.contains(id) && mcpServerIds.size >= maximumMcpServerCount) {
                false
            } else {
                mcpServerIds = mcpServerIds + id
                permission = AidenScheduledTaskPermission.FULL
                workspaceId = null
                true
            }
        } else {
            mcpServerIds = mcpServerIds - id
            true
        }
    }

    fun applyPermission(permission: AidenScheduledTaskPermission) {
        this.permission = permission
        if (permission != AidenScheduledTaskPermission.FULL) mcpServerIds = emptySet()
    }

    fun setWorkspace(workspaceId: String?) {
        this.workspaceId = workspaceId
        if (workspaceId != null) mcpServerIds = emptySet()
    }

    fun mcpAccessReviewSummary(currentMcpServers: List<AidenScheduledMcpServer>): String {
        if (mcpServerIds.isEmpty()) return "No connectors"
        val serversById = currentMcpServers.associate { it.id to it.name }
        return mcpServerIds.sorted().joinToString(", ") { id ->
            serversById[id] ?: "Unavailable connection: $id"
        }
    }

    val mutation: AidenScheduledTaskMutation
        get() = AidenScheduledTaskMutation(
            name = name.trim(),
            schedule = schedule.trim(),
            timezone = timezone.trim(),
            mode = mode,
            permission = permission,
            workspaceId = workspaceId,
            botId = botId?.trim()?.takeIf { it.isNotEmpty() },
            providerId = providerId.takeIf { mode == AidenScheduledTaskMode.LLM },
            modelId = modelId.takeIf { mode == AidenScheduledTaskMode.LLM },
            mcpServerIds = if (mode == AidenScheduledTaskMode.LLM && hasResolvedMcpScope) {
                mcpServerIds.sorted()
            } else {
                null
            },
            scriptId = scriptId.takeIf { mode == AidenScheduledTaskMode.SCRIPT },
            prompt = prompt.trim().takeIf { mode == AidenScheduledTaskMode.LLM },
            preScript = preScript?.trim()?.takeIf { it.isNotEmpty() },
            postScript = postScript?.trim()?.takeIf { it.isNotEmpty() },
            notify = notify,
            enabled = enabled,
            confirmedForeground = true
        )

    companion object {
        const val maximumMcpServerCount = 16

        fun newManualDefault(timezone: String = ZoneId.systemDefault().id): AidenScheduledTaskDraft =
            AidenScheduledTaskDraft(
                cadence = AidenScheduledCadence(),
                timezone = timezone
            )

        fun fromTask(
            task: AidenScheduledTask,
            currentMcpServers: List<AidenScheduledMcpServer>?
        ): AidenScheduledTaskDraft {
            val legacy = task.usesLegacyInheritedMcpAccess
            val resolvedMcpIds = when {
                legacy -> currentMcpServers?.mapTo(mutableSetOf()) { it.id } ?: emptySet()
                else -> task.mcpServerIds.orEmpty().toSet()
            }
            return AidenScheduledTaskDraft(
                name = task.name,
                prompt = task.prompt.orEmpty(),
                cadence = AidenScheduledCadence.parse(task.schedule),
                timezone = task.timezone,
                mode = task.mode,
                permission = task.permission,
                workspaceId = task.workspaceId,
                providerId = task.providerId,
                modelId = task.modelId,
                mcpServerIds = resolvedMcpIds,
                scriptId = task.scriptId,
                notify = task.notify,
                enabled = task.enabled,
                hasResolvedMcpScope = !legacy || currentMcpServers != null
            )
        }
    }
}

/** iOS-style helper aliases for the draft's permission and cadence selectors. */
fun AidenScheduledTaskDraft.setPermission(permission: AidenScheduledTaskPermission) {
    applyPermission(permission)
}

fun AidenScheduledTaskDraft.setCadence(next: AidenScheduledCadence) {
    cadence = next
}

/** Friendly cron cadence presets; round-trips with standard five-field cron strings. */
data class AidenScheduledCadence(
    var kind: Kind = Kind.WEEKDAYS,
    var intervalMinutes: Int = 15,
    var minute: Int = 0,
    var hour: Int = 9,
    var weekday: Int = 1,
    var dayOfMonth: Int = 1,
    var customCron: String = defaultCron
) {
    enum class Kind(val title: String) {
        MINUTES("Every few minutes"),
        HOURLY("Every hour"),
        DAILY("Every day"),
        WEEKDAYS("Weekdays"),
        WEEKLY("Every week"),
        MONTHLY("Every month"),
        CUSTOM("Custom schedule")
    }

    val cronExpression: String
        get() {
            val clampedMinute = minute.coerceIn(0, 59)
            val clampedHour = hour.coerceIn(0, 23)
            val clampedInterval = intervalMinutes.coerceIn(2, 59)
            val clampedWeekday = weekday.coerceIn(0, 6)
            val clampedDay = dayOfMonth.coerceIn(1, 31)
            return when (kind) {
                Kind.MINUTES -> "*/$clampedInterval * * * *"
                Kind.HOURLY -> "$clampedMinute * * * *"
                Kind.DAILY -> "$clampedMinute $clampedHour * * *"
                Kind.WEEKDAYS -> "$clampedMinute $clampedHour * * 1-5"
                Kind.WEEKLY -> "$clampedMinute $clampedHour * * $clampedWeekday"
                Kind.MONTHLY -> "$clampedMinute $clampedHour $clampedDay * *"
                Kind.CUSTOM -> customCron
            }
        }

    companion object {
        const val defaultCron = "0 9 * * 1-5"

        val weekdayNames: List<Pair<Int, String>> = listOf(
            0 to "Sunday",
            1 to "Monday",
            2 to "Tuesday",
            3 to "Wednesday",
            4 to "Thursday",
            5 to "Friday",
            6 to "Saturday"
        )

        fun parse(cron: String): AidenScheduledCadence {
            val trimmed = cron.trim()
            if (trimmed.isEmpty()) return AidenScheduledCadence()
            val parts = trimmed.split(Regex("\\s+"))
            if (parts.size != 5) {
                return AidenScheduledCadence(kind = Kind.CUSTOM, customCron = trimmed)
            }
            val minField = parts[0]
            val hourField = parts[1]
            val domField = parts[2]
            val monthField = parts[3]
            val dowField = parts[4]

            if (minField.startsWith("*/")) {
                val interval = asciiNumber(minField.drop(2), 2..59)
                if (interval != null && hourField == "*" && domField == "*" && monthField == "*" && dowField == "*") {
                    return AidenScheduledCadence(
                        kind = Kind.MINUTES,
                        intervalMinutes = interval,
                        customCron = trimmed
                    )
                }
            }
            val parsedMinute = asciiNumber(minField, 0..59)
            if (parsedMinute != null && hourField == "*" && domField == "*" && monthField == "*" && dowField == "*") {
                return AidenScheduledCadence(
                    kind = Kind.HOURLY,
                    minute = parsedMinute,
                    customCron = trimmed
                )
            }
            val parsedHour = asciiNumber(hourField, 0..23)
            if (parsedMinute != null && parsedHour != null && monthField == "*") {
                if (domField == "*" && dowField == "*") {
                    return AidenScheduledCadence(
                        kind = Kind.DAILY,
                        minute = parsedMinute,
                        hour = parsedHour,
                        customCron = trimmed
                    )
                }
                if (domField == "*" && dowField == "1-5") {
                    return AidenScheduledCadence(
                        kind = Kind.WEEKDAYS,
                        minute = parsedMinute,
                        hour = parsedHour,
                        customCron = trimmed
                    )
                }
                if (domField == "*") {
                    val parsedWeekday = asciiNumber(dowField, 0..7)
                    if (parsedWeekday != null) {
                        return AidenScheduledCadence(
                            kind = Kind.WEEKLY,
                            minute = parsedMinute,
                            hour = parsedHour,
                            weekday = if (parsedWeekday == 7) 0 else parsedWeekday,
                            customCron = trimmed
                        )
                    }
                }
                val parsedDay = asciiNumber(domField, 1..31)
                if (parsedDay != null && dowField == "*") {
                    return AidenScheduledCadence(
                        kind = Kind.MONTHLY,
                        minute = parsedMinute,
                        hour = parsedHour,
                        dayOfMonth = parsedDay,
                        customCron = trimmed
                    )
                }
            }
            return AidenScheduledCadence(kind = Kind.CUSTOM, customCron = trimmed)
        }

        private fun asciiNumber(value: String, range: IntRange): Int? {
            if (value.isEmpty() || value.any { it !in '0'..'9' }) return null
            val number = value.toIntOrNull() ?: return null
            return number.takeIf { it in range }
        }
    }
}

/** iOS-compatible human summary for a five-field cron expression. */
fun AidenScheduledTaskPresentation.cadence(schedule: String): String {
    val fields = schedule.trim().split(Regex("\\s+")).filter { it.isNotEmpty() }
    val normalized = when {
        fields.size == 5 -> fields
        fields.size == 6 && fields.first() == "0" -> fields.drop(1)
        else -> return "Custom schedule"
    }
    val minuteField = normalized[0]
    val hourField = normalized[1]
    val dayOfMonth = normalized[2]
    val month = normalized[3]
    val dayOfWeek = normalized[4]

    if (month != "*") return "Custom schedule"
    if (dayOfMonth == "*") {
        if (hourField == "*" && dayOfWeek == "*") {
            if (minuteField == "*") return "Every minute"
            parseInterval(minuteField, 1..59)?.let { interval ->
                return if (interval == 1) "Every minute" else "Every $interval minutes"
            }
            parseCronNumber(minuteField, 0..59)?.let { minute ->
                if (minute == 0) return "Every hour"
                return if (minute == 1) {
                    "Every hour at 1 minute past"
                } else {
                    "Every hour at $minute minutes past"
                }
            }
        }
        if (minuteField == "0" && dayOfWeek == "*") {
            parseInterval(hourField, 1..23)?.let { hours ->
                return if (hours == 1) "Every hour" else "Every $hours hours"
            }
        }
        val minute = parseCronNumber(minuteField, 0..59) ?: return "Custom schedule"
        val hour = parseCronNumber(hourField, 0..23) ?: return "Custom schedule"
        val time = clockLabel(hour, minute)
        if (dayOfWeek == "*") return "Every day at $time"
        if (dayOfWeek == "1-5") return "Weekdays at $time"
        val weekday = parseCronNumber(dayOfWeek, 0..7) ?: return "Custom schedule"
        val normalizedWeekday = if (weekday == 7) 0 else weekday
        val weekdayName = AidenScheduledCadence.weekdayNames[normalizedWeekday].second
        return "Every $weekdayName at $time"
    }

    if (dayOfWeek == "*") {
        val day = parseCronNumber(dayOfMonth, 1..31)
        val minute = parseCronNumber(minuteField, 0..59)
        val hour = parseCronNumber(hourField, 0..23)
        if (day != null && minute != null && hour != null) {
            return "Monthly on the ${ordinalDay(day)} at ${clockLabel(hour, minute)}"
        }
    }
    return "Custom schedule"
}

private fun parseCronNumber(value: String, range: IntRange): Int? {
    if (value.isEmpty() || value.any { it !in '0'..'9' }) return null
    val number = value.toIntOrNull() ?: return null
    return number.takeIf { it in range }
}

private fun parseInterval(value: String, range: IntRange): Int? {
    if (!value.startsWith("*/")) return null
    return parseCronNumber(value.drop(2), range)
}

private fun ordinalDay(day: Int): String {
    val suffix = when {
        day % 100 in 11..13 -> "th"
        day % 10 == 1 -> "st"
        day % 10 == 2 -> "nd"
        day % 10 == 3 -> "rd"
        else -> "th"
    }
    return "$day$suffix"
}

private fun clockLabel(hour: Int, minute: Int): String {
    val suffix = if (hour < 12) "AM" else "PM"
    val displayHour = when (val normalized = hour % 12) {
        0 -> 12
        else -> normalized
    }
    return String.format(Locale.US, "%d:%02d %s", displayHour, minute, suffix)
}

private val CRON_MONTH_NAMES = mapOf(
    "JAN" to 1, "FEB" to 2, "MAR" to 3, "APR" to 4, "MAY" to 5, "JUN" to 6,
    "JUL" to 7, "AUG" to 8, "SEP" to 9, "OCT" to 10, "NOV" to 11, "DEC" to 12
)

private val CRON_WEEKDAY_NAMES = mapOf(
    "SUN" to 0, "MON" to 1, "TUE" to 2, "WED" to 3, "THU" to 4, "FRI" to 5, "SAT" to 6
)

private data class AidenCronSchedule(
    val minutes: List<Int>,
    val hours: List<Int>,
    val daysOfMonth: Set<Int>,
    val months: Set<Int>,
    val daysOfWeek: Set<Int>,
    val dayOfMonthWildcard: Boolean,
    val dayOfWeekWildcard: Boolean
) {
    fun matchesDate(date: LocalDate): Boolean {
        if (date.monthValue !in months) return false
        val dayOfMonthMatch = date.dayOfMonth in daysOfMonth
        val cronWeekday = date.dayOfWeek.value % 7
        val dayOfWeekMatch = cronWeekday in daysOfWeek
        return when {
            dayOfMonthWildcard && dayOfWeekWildcard -> true
            dayOfMonthWildcard -> dayOfWeekMatch
            dayOfWeekWildcard -> dayOfMonthMatch
            else -> dayOfMonthMatch || dayOfWeekMatch
        }
    }
}

private fun parseCronSchedule(cron: String): AidenCronSchedule? {
    val tokens = cron.trim().split(Regex("\\s+")).filter { it.isNotEmpty() }
    val parts = when {
        tokens.size == 5 -> tokens
        tokens.size == 6 && tokens.first() == "0" -> tokens.drop(1)
        else -> return null
    }
    val minute = parseCronField(parts[0], 0, 59) ?: return null
    val hour = parseCronField(parts[1], 0, 23) ?: return null
    val dayOfMonth = parseCronField(parts[2], 1, 31) ?: return null
    val month = parseCronField(parts[3], 1, 12, CRON_MONTH_NAMES) ?: return null
    val dayOfWeek = parseCronField(parts[4], 0, 7, CRON_WEEKDAY_NAMES, normalizeSunday = true) ?: return null
    return AidenCronSchedule(
        minutes = minute.first.sorted(),
        hours = hour.first.sorted(),
        daysOfMonth = dayOfMonth.first,
        months = month.first,
        daysOfWeek = dayOfWeek.first,
        dayOfMonthWildcard = dayOfMonth.second,
        dayOfWeekWildcard = dayOfWeek.second
    )
}

private fun parseCronField(
    raw: String,
    min: Int,
    max: Int,
    names: Map<String, Int>? = null,
    normalizeSunday: Boolean = false
): Pair<Set<Int>, Boolean>? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    val wildcard = trimmed.startsWith("*")
    val values = sortedSetOf<Int>()
    for (part in trimmed.split(',')) {
        val token = part.trim()
        if (token.isEmpty()) return null
        val slashParts = token.split('/')
        if (slashParts.size > 2) return null
        val base = slashParts[0]
        val step = if (slashParts.size == 2) {
            val rawStep = slashParts[1]
            val parsed = parseCronDigits(rawStep) ?: return null
            if (parsed <= 0) return null
            parsed
        } else {
            1
        }
        val range = when {
            base == "*" -> min..max
            base.contains('-') -> {
                val bounds = base.split('-')
                if (bounds.size != 2) return null
                val start = parseCronValue(bounds[0], min, max, names) ?: return null
                val end = parseCronValue(bounds[1], min, max, names) ?: return null
                if (start > end) return null
                start..end
            }
            else -> {
                val value = parseCronValue(base, min, max, names) ?: return null
                if (slashParts.size == 2) value..max else value..value
            }
        }
        var value = range.first
        while (value <= range.last) {
            values.add(if (normalizeSunday && value == 7) 0 else value)
            value += step
        }
    }
    if (values.isEmpty()) return null
    return values to wildcard
}

private fun parseCronValue(raw: String, min: Int, max: Int, names: Map<String, Int>?): Int? {
    val value = names?.get(raw.uppercase(Locale.US)) ?: parseCronDigits(raw) ?: return null
    return value.takeIf { it in min..max }
}

private fun parseCronDigits(raw: String): Int? {
    if (raw.isEmpty() || raw.any { it !in '0'..'9' }) return null
    return raw.toIntOrNull()
}

/** Computes upcoming run instants for a standard five-field cron expression and timezone. */
fun nextRunInstants(
    cron: String,
    timezone: String,
    count: Int = 3,
    from: Instant = Instant.now()
): List<Instant> {
    val zoneName = timezone.trim()
    if (zoneName.isEmpty()) return emptyList()
    val zone = try {
        ZoneId.of(zoneName)
    } catch (_: Exception) {
        return emptyList()
    }
    return nextRunInstants(cron, zone, count, from)
}

fun nextRunInstants(
    cron: String,
    zone: ZoneId,
    count: Int = 3,
    from: Instant = Instant.now()
): List<Instant> {
    if (count <= 0) return emptyList()
    val spec = parseCronSchedule(cron) ?: return emptyList()
    val requested = count.coerceAtMost(20)
    val result = ArrayList<Instant>(requested)
    var date = from.atZone(zone).toLocalDate()
    val lastDate = date.plusYears(10)
    while (!date.isAfter(lastDate) && result.size < requested) {
        if (spec.matchesDate(date)) {
            val dayCandidates = ArrayList<Instant>()
            for (hour in spec.hours) {
                for (minute in spec.minutes) {
                    val local = LocalDateTime.of(date, LocalTime.of(hour, minute))
                    val zoned = local.atZone(zone)
                    if (zoned.toLocalDate() != date || zoned.hour != hour || zoned.minute != minute) continue
                    val instant = zoned.toInstant()
                    if (instant > from) dayCandidates.add(instant)
                }
            }
            dayCandidates.sort()
            for (instant in dayCandidates) {
                if (result.size >= requested) break
                if (result.lastOrNull() != instant) result.add(instant)
            }
        }
        date = date.plusDays(1)
    }
    return result
}

/** Result of one editor save attempt, including whether a retry may reuse its Idempotency-Key. */
sealed interface AidenScheduledTaskSaveOutcome {
    data class Saved(val task: AidenScheduledTask) : AidenScheduledTaskSaveOutcome
    data class Failed(
        val message: String,
        val issue: AidenScheduledTaskDraftIssue? = null,
        val ambiguous: Boolean = false
    ) : AidenScheduledTaskSaveOutcome
}

/**
 * Runs create/edit mutations with validation, stable Idempotency-Keys across
 * ambiguous retries, and no state changes on failure. Callers only replace
 * their task after [Saved] comes back, so a failed edit rolls back cleanly.
 */
class AidenScheduledTaskEditorController(
    private val transport: AidenScheduledTaskMutationTransport?,
    private val replacing: AidenScheduledTask? = null,
    private val currentMcpServers: List<AidenScheduledMcpServer>? = null,
    private val canWrite: Boolean = true,
    private val makeKey: () -> String = { UUID.randomUUID().toString() },
    private val isAmbiguousFailure: (Throwable) -> Boolean = { error ->
        AidenRemoteFailureClassification.isAmbiguous(error, AidenRemoteFailurePolicy.CACHED_REJECTION_LEDGER)
    },
    private val fallbackErrorMessage: String = "Aiden couldn't save this scheduled task.",
    private val unavailableMessage: String = "Connect to your paired desktop to save this scheduled task.",
    private val writeRequiredMessage: String = "Schedule write access is required to change scheduled tasks.",
    private val alreadySavingMessage: String = "Aiden is already saving this scheduled task."
) {
    private var saving = false
    private val keys = mutableMapOf<String, String>()

    val isSaving: Boolean get() = saving

    var errorMessage: String? = null
        private set

    fun clearError() {
        errorMessage = null
    }

    fun validationIssue(draft: AidenScheduledTaskDraft): AidenScheduledTaskDraftIssue? =
        draft.reviewValidationIssue(replacing, currentMcpServers)

    suspend fun loadScripts(workspaceId: String?): List<AidenScheduledScript>? =
        transport?.loadScripts(workspaceId)

    suspend fun loadMcpServers(): List<AidenScheduledMcpServer>? =
        transport?.loadMcpServers()

    suspend fun previewSchedule(cron: String, timezone: String, count: Int = 3): List<Instant>? =
        transport?.previewSchedule(cron, timezone, count)

    suspend fun save(draft: AidenScheduledTaskDraft): AidenScheduledTaskSaveOutcome {
        if (saving) {
            return AidenScheduledTaskSaveOutcome.Failed(alreadySavingMessage)
        }
        val issue = validationIssue(draft)
        if (issue != null) {
            errorMessage = issue.message
            return AidenScheduledTaskSaveOutcome.Failed(issue.message, issue = issue)
        }
        if (!canWrite) {
            errorMessage = writeRequiredMessage
            return AidenScheduledTaskSaveOutcome.Failed(writeRequiredMessage)
        }
        val activeTransport = transport
        if (activeTransport == null) {
            errorMessage = unavailableMessage
            return AidenScheduledTaskSaveOutcome.Failed(unavailableMessage)
        }
        val mutation = draft.mutation
        val task = replacing
        val action = if (task == null) {
            "create:$mutation"
        } else {
            "update:${task.id}:${task.revision}:$mutation"
        }
        val key = keys.getOrPut(action) { makeKey() }
        saving = true
        errorMessage = null
        return try {
            val saved = if (task == null) {
                activeTransport.createTask(mutation, key)
            } else {
                activeTransport.updateTask(task.id, task.revision, mutation, key)
            }
            keys.remove(action)
            errorMessage = null
            AidenScheduledTaskSaveOutcome.Saved(saved)
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            val ambiguous = isAmbiguousFailure(error)
            if (!ambiguous) keys.remove(action)
            val message = error.message?.takeIf { it.isNotBlank() } ?: fallbackErrorMessage
            errorMessage = message
            AidenScheduledTaskSaveOutcome.Failed(message, ambiguous = ambiguous)
        } finally {
            saving = false
        }
    }
}

/** Replaces or appends [saved] by task id while keeping every other task untouched. */
fun aidenScheduledTasksUpserting(
    tasks: List<AidenScheduledTask>,
    saved: AidenScheduledTask
): List<AidenScheduledTask> = tasks.filterNot { it.id == saved.id } + saved
