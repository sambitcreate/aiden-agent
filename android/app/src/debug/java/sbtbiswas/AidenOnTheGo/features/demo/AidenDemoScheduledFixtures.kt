package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonObject
import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.time.temporal.ChronoUnit
import java.util.Collections
import java.util.Locale
import java.util.WeakHashMap

internal data class TaskFixture(
    val id: String,
    val name: String,
    val enabled: Boolean,
    val schedule: String,
    val mode: String,
    val permission: String,
    val notify: Boolean,
    val running: Boolean,
    val workspaceId: String?,
    val providerId: String?,
    val modelId: String?,
    val prompt: String?,
    val scriptId: String?,
    val mcpServerIds: List<String>?,
    val lastRunAt: Instant?,
    val lastResult: String?,
    val nextRunAt: Instant?,
    val createdAt: Instant,
    val updatedAt: Instant
)

internal fun demoScheduledScriptId(seed: String): String =
    "script_" + AidenDemoContent.base64Url(AidenDemoContent.sha256(seed))

internal fun nightlyChecksScriptId(): String = demoScheduledScriptId("demo-nightly-checks")

internal fun releaseNotesScriptId(): String = demoScheduledScriptId("demo-release-notes")

internal fun AidenDemoFixtures.taskFixtures(): List<TaskFixture> {
    val created = at(14 * 86_400)
    val updated = at(2 * 86_400)
    val result = mutableListOf(
        TaskFixture(
            "task_morning_brief", "Morning brief", true, "0 8 * * 1-5", "llm", "read-only", true, false,
            AidenDemoIds.WORKSPACE_APP, "demo", "demo-medium",
            "Summarise yesterday's commits and open reviews.", null, null,
            at(8 * 3600), "success", at(-16 * 3600), created, updated
        ),
        TaskFixture(
            "task_backup_notes", "Back up notes", false, "30 23 * * *", "script", "full", false, false,
            AidenDemoIds.WORKSPACE_NOTES, null, null,
            null, AidenDemoContent.backupScriptId(), null,
            at(3 * 86_400), "silent", null, created, updated
        )
    )
    if (isStudio) {
        result += TaskFixture(
            "task_inbox_triage", "Triage new issues", true, "0 * * * *", "llm", "full", false, true,
            null, "demo", "demo-medium",
            "Label new issues and flag anything urgent.", null, listOf("mcp_linear", "mcp_github"),
            at(600), "success", at(-3000), created, updated
        )
        result += TaskFixture(
            "task_test_sweep", "Nightly test sweep", true, "0 2 * * *", "llm", "read-only", true, false,
            AidenDemoIds.WORKSPACE_APP, "demo", "demo-medium",
            "Run the full test suite and summarise any failures.", null, null,
            at(9 * 3600), "error", at(-15 * 3600), created, updated
        )
        result += TaskFixture(
            "task_nightly_checks", "Nightly checks", true, "0 2 * * *", "script", "full", true, false,
            AidenDemoIds.WORKSPACE_APP, null, null,
            null, nightlyChecksScriptId(), null,
            at(9 * 3600), "success", at(-15 * 3600), created, updated
        )
        result += TaskFixture(
            "task_postgres_health", "Postgres health check", true, "0 */6 * * *", "llm", "full", false, false,
            null, "demo", "demo-medium",
            "Check replica lag and summarise any anomalies.", null, listOf("mcp_postgres_read_only"),
            at(2 * 3600), "success", at(-4 * 3600), created, updated
        )
    } else {
        result += TaskFixture(
            "task_release_notes", "Release notes", true, "0 17 * * 5", "script", "full", true, false,
            AidenDemoIds.WORKSPACE_APP, null, null,
            null, releaseNotesScriptId(), null,
            at(3 * 86_400), "success", at(-2 * 86_400), created, updated
        )
        result += TaskFixture(
            "task_release_check", "Release PR review", true, "0 9 * * *", "llm", "full", true, false,
            null, "demo", "demo-medium",
            "Review open pull requests for the release branch.", null, listOf("mcp_github"),
            at(1800), "success", at(-(24 * 3600 - 1800)), created, updated
        )
        result += TaskFixture(
            "task_weekly_digest", "Weekly digest", true, "0 9 * * 1", "llm", "read-only", true, false,
            AidenDemoIds.WORKSPACE_APP, "demo", "demo-medium",
            "Summarise last week and list the reviews still open.", null, null,
            at(2 * 86_400), "success", at(-5 * 86_400), created, updated
        )
    }
    return result
}

private class DemoScheduledState {
    val tasks: LinkedHashMap<String, MutableMap<String, Any?>> = linkedMapOf()
    val revisionNumbers: MutableMap<String, Int> = mutableMapOf()
    val idempotent: MutableMap<String, MutableMap<String, Any?>> = mutableMapOf()
    var initialized: Boolean = false
    var counter: Int = 0
}

private val scheduledStates: MutableMap<AidenDemoFixtures, DemoScheduledState> =
    Collections.synchronizedMap(WeakHashMap())

private fun AidenDemoFixtures.demoScheduleState(): DemoScheduledState = synchronized(scheduledStates) {
    scheduledStates.getOrPut(this) { DemoScheduledState() }.also { state ->
        if (!state.initialized) {
            state.initialized = true
            for (fixture in taskFixtures()) {
                state.tasks[fixture.id] = fixture.toTaskPayload()
                state.revisionNumbers[fixture.id] = 1
            }
        }
    }
}

private fun TaskFixture.toTaskPayload(): MutableMap<String, Any?> {
    val payload = AidenDemoJson.map(
        "id" to id,
        "revision" to "rev_${id}_1",
        "name" to name,
        "enabled" to enabled,
        "schedule" to schedule,
        "timezone" to "America/Los_Angeles",
        "mode" to mode,
        "permission" to permission,
        "notify" to notify,
        "running" to running,
        "createdAt" to AidenDemoJson.ts(createdAt),
        "updatedAt" to AidenDemoJson.ts(updatedAt)
    )
    workspaceId?.let { payload["workspaceId"] = it }
    providerId?.let { payload["providerId"] = it }
    modelId?.let { payload["modelId"] = it }
    mcpServerIds?.let { payload["mcpServerIds"] = it }
    scriptId?.let { payload["scriptId"] = it }
    prompt?.let { payload["prompt"] = it }
    nextRunAt?.let { payload["nextRunAt"] = AidenDemoJson.ts(it) }
    lastRunAt?.let { payload["lastRunAt"] = AidenDemoJson.ts(it) }
    lastResult?.let { payload["lastResult"] = it }
    return payload
}

internal fun AidenDemoFixtures.scheduledTasksPayload(): Map<String, Any?> {
    val state = demoScheduleState()
    return AidenDemoJson.map("tasks" to state.tasks.values.toList())
}

internal fun AidenDemoFixtures.scheduledScriptsPayload(): Map<String, Any?> = AidenDemoJson.map(
    "scripts" to listOf(
        AidenDemoJson.map("id" to AidenDemoContent.backupScriptId(), "name" to "Back up notes"),
        AidenDemoJson.map("id" to nightlyChecksScriptId(), "name" to "nightly-checks.sh"),
        AidenDemoJson.map("id" to releaseNotesScriptId(), "name" to "release-notes.py")
    )
)

internal fun AidenDemoFixtures.scheduledMcpServersPayload(): Map<String, Any?> = AidenDemoJson.map(
    "servers" to listOf(
        AidenDemoJson.map("id" to "mcp_github", "name" to "GitHub"),
        AidenDemoJson.map("id" to "mcp_linear", "name" to "Linear"),
        AidenDemoJson.map("id" to "mcp_postgres_read_only", "name" to "Postgres Read-Only")
    )
)

internal fun AidenDemoFixtures.scheduledCreate(body: JsonObject?, idempotencyKey: String?): AidenDemoReply {
    val state = demoScheduleState()
    if (idempotencyKey != null) {
        state.idempotent[idempotencyKey]?.let { return AidenDemoReply.json(it, status = 201) }
    }
    validateTaskMutation(body)?.let { return invalidRequest(it) }
    val request = body ?: return invalidRequest("Missing body")
    val name = request.stringValue("name")!!.trim()
    val id = newScheduledTaskId(state, name)
    val task = AidenDemoJson.map(
        "id" to id,
        "revision" to "rev_${id}_1",
        "name" to name,
        "enabled" to true,
        "schedule" to request.stringValue("schedule")!!,
        "timezone" to request.stringValue("timezone")!!,
        "mode" to request.stringValue("mode")!!,
        "permission" to request.stringValue("permission")!!,
        "notify" to (request.booleanValue("notify") ?: true),
        "running" to false,
        "createdAt" to AidenDemoJson.ts(now),
        "updatedAt" to AidenDemoJson.ts(now)
    )
    applyTaskMutation(task, request)
    state.tasks[id] = task
    state.revisionNumbers[id] = 1
    idempotencyKey?.let { state.idempotent[it] = task }
    return AidenDemoReply.json(task, status = 201)
}

internal fun AidenDemoFixtures.scheduledUpdate(taskId: String, body: JsonObject?): AidenDemoReply? {
    val state = demoScheduleState()
    val task = state.tasks[taskId] ?: return null
    validateTaskMutation(body)?.let { return invalidRequest(it) }
    val request = body ?: return invalidRequest("Missing body")
    applyTaskMutation(task, request)
    bumpScheduledRevision(state, task)
    return AidenDemoReply.json(task)
}

private fun AidenDemoFixtures.newScheduledTaskId(state: DemoScheduledState, name: String): String {
    val slug = name.lowercase(Locale.US)
        .map { if (it in 'a'..'z' || it in '0'..'9') it else '_' }
        .joinToString("")
        .trim('_')
        .take(36)
        .ifEmpty { "task" }
    var candidate = "task_$slug"
    while (state.tasks.containsKey(candidate)) {
        state.counter += 1
        candidate = "task_${slug}_${state.counter}"
    }
    return candidate
}

private fun validateTaskMutation(body: JsonObject?): String? {
    if (body == null) return "Missing task body"
    val name = body.stringValue("name")?.trim().orEmpty()
    if (name.isEmpty() || name.codePointCount(0, name.length) > 120) return "Invalid task name"
    val schedule = body.stringValue("schedule").orEmpty()
    if (schedule.isEmpty() || schedule.codePointCount(0, schedule.length) > 500) return "Invalid schedule"
    val timezone = body.stringValue("timezone").orEmpty()
    if (timezone.isEmpty() || timezone.codePointCount(0, timezone.length) > 120 ||
        runCatching { ZoneId.of(timezone) }.isFailure
    ) return "Invalid timezone"
    val mode = body.stringValue("mode")
    if (mode != "llm" && mode != "script") return "Invalid mode"
    val permission = body.stringValue("permission")
    if (permission != "read-only" && permission != "full") return "Invalid permission"
    val workspaceId = body.stringValue("workspaceId")
    if (workspaceId != null && (workspaceId.isEmpty() || workspaceId.codePointCount(0, workspaceId.length) > 128)) {
        return "Invalid workspaceId"
    }
    val providerId = body.stringValue("providerId")
    if (providerId != null && (providerId.isEmpty() || providerId.codePointCount(0, providerId.length) > 256)) {
        return "Invalid providerId"
    }
    val modelId = body.stringValue("modelId")
    if (modelId != null && (modelId.isEmpty() || modelId.codePointCount(0, modelId.length) > 256)) {
        return "Invalid modelId"
    }
    val prompt = body.stringValue("prompt")
    if (prompt != null && prompt.codePointCount(0, prompt.length) > 32_768) return "Invalid prompt"
    val scriptId = body.stringValue("scriptId")
    if (scriptId != null && !scriptId.matches(Regex("^script_[A-Za-z0-9_-]{43}$"))) return "Invalid scriptId"
    val mcpServerIds = body.arrayAt("mcpServerIds")?.mapNotNull { it.stringContent() }
    if (mcpServerIds != null) {
        if (mcpServerIds.size > 64 || mcpServerIds.toSet().size != mcpServerIds.size ||
            mcpServerIds.any { it.isEmpty() || it.codePointCount(0, it.length) > 256 }
        ) return "Invalid mcpServerIds"
    }
    return null
}

private fun AidenDemoFixtures.applyTaskMutation(task: MutableMap<String, Any?>, body: JsonObject) {
    task["name"] = body.stringValue("name")!!.trim()
    task["schedule"] = body.stringValue("schedule")!!
    task["timezone"] = body.stringValue("timezone")!!
    task["mode"] = body.stringValue("mode")!!
    task["permission"] = body.stringValue("permission")!!
    task["notify"] = body.booleanValue("notify") ?: true
    task["workspaceId"] = body.stringValue("workspaceId")
    task["providerId"] = body.stringValue("providerId")
    task["modelId"] = body.stringValue("modelId")
    task["prompt"] = body.stringValue("prompt")
    task["scriptId"] = body.stringValue("scriptId")
    task["mcpServerIds"] = body.arrayAt("mcpServerIds")?.mapNotNull { it.stringContent() }
    val timezone = body.stringValue("timezone")!!
    val next = runCatching {
        cronPreview(body.stringValue("schedule")!!, ZoneId.of(timezone), now, 1)?.firstOrNull()
    }.getOrNull()
    task["nextRunAt"] = next?.let { AidenDemoJson.ts(it) }
    task["updatedAt"] = AidenDemoJson.ts(now)
}

private fun bumpScheduledRevision(state: DemoScheduledState, task: MutableMap<String, Any?>) {
    val id = task["id"] as? String ?: return
    val next = (state.revisionNumbers[id] ?: 1) + 1
    state.revisionNumbers[id] = next
    task["revision"] = "rev_${id}_$next"
}

internal fun AidenDemoFixtures.scheduledPreview(body: JsonObject?): AidenDemoReply {
    if (body == null) return invalidRequest("Missing body")
    val cron = body.stringValue("cron") ?: return invalidRequest("Missing cron")
    val timezone = body.stringValue("timezone") ?: return invalidRequest("Missing timezone")
    val count = (body.intValue("count") ?: 3).coerceIn(1, 20)
    val zone = runCatching { ZoneId.of(timezone) }.getOrNull() ?: return invalidRequest("Invalid timezone")
    val dates = cronPreview(cron, zone, now, count) ?: return invalidRequest("Invalid schedule")
    return AidenDemoReply.json(AidenDemoJson.map("dates" to dates.map { AidenDemoJson.ts(it) }))
}

internal data class ScheduleRunFixture(
    val id: String,
    val taskId: String,
    val status: String,
    val startedAt: Instant,
    val finishedAt: Instant,
    val summary: String?,
    val errorCode: String?
)

internal fun AidenDemoFixtures.runsFor(host: Boolean): Map<String, List<ScheduleRunFixture>> {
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
        "task_backup_notes" to listOf(run("task_backup_notes", 1, 3 * 86_400, "succeeded")),
        "task_nightly_checks" to listOf(
            run("task_nightly_checks", 2, 9 * 3600, "succeeded", "Nightly checks passed: 416 tests green."),
            run("task_nightly_checks", 1, 33 * 3600, "succeeded", "Nightly checks passed: 414 tests green.")
        ),
        "task_postgres_health" to listOf(
            run("task_postgres_health", 2, 2 * 3600, "succeeded", "Replica lag stayed under 0.5s; no slow queries."),
            run("task_postgres_health", 1, 8 * 3600, "succeeded", "Replica lag 0.3s; no anomalies.")
        ),
        "task_release_notes" to listOf(
            run("task_release_notes", 1, 3 * 86_400, "succeeded", "Generated 12 release notes from merged PRs.")
        ),
        "task_release_check" to listOf(
            run("task_release_check", 2, 1800, "succeeded", "Reviewed four open PRs; one is waiting on tests."),
            run("task_release_check", 1, 24 * 3600, "succeeded", "Reviewed two open PRs; both are green.")
        ),
        "task_weekly_digest" to listOf(
            run("task_weekly_digest", 1, 2 * 86_400, "succeeded", "Sent last week's digest to the team.")
        )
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

internal fun AidenDemoFixtures.scheduledTaskPayload(taskId: String): Map<String, Any?>? =
    demoScheduleState().tasks[taskId]

internal fun AidenDemoFixtures.scheduledRunsPayload(taskId: String): Map<String, Any?>? {
    if (scheduledTaskPayload(taskId) == null) return null
    val runs = runsFor(isStudio)[taskId].orEmpty().map { run ->
        val payload = AidenDemoJson.map(
            "id" to run.id,
            "taskId" to run.taskId,
            "status" to run.status,
            "startedAt" to AidenDemoJson.ts(run.startedAt),
            "finishedAt" to AidenDemoJson.ts(run.finishedAt)
        )
        run.summary?.let { payload["summary"] = it }
        run.errorCode?.let { payload["errorCode"] = it }
        payload
    }
    return AidenDemoJson.map("runs" to runs)
}

internal fun AidenDemoFixtures.scheduledTaskAction(taskId: String, action: String): AidenDemoReply? {
    val state = demoScheduleState()
    val task = state.tasks[taskId] ?: return null
    val next = when (action) {
        "pause" -> false
        "resume" -> true
        else -> return null
    }
    task["enabled"] = next
    task["updatedAt"] = AidenDemoJson.ts(now)
    bumpScheduledRevision(state, task)
    return AidenDemoReply.json(task, status = 202)
}

internal fun AidenDemoFixtures.scheduledRunNow(taskId: String): Map<String, Any?>? {
    if (scheduledTaskPayload(taskId) == null) return null
    val runId = "${taskId}_run_${now.toEpochMilli()}"
    return AidenDemoJson.map(
        "taskId" to taskId,
        "runId" to runId,
        "status" to "accepted",
        "acceptedAt" to AidenDemoJson.ts(now)
    )
}

internal fun AidenDemoFixtures.scheduledDelete(taskId: String): AidenDemoReply {
    val state = demoScheduleState()
    if (state.tasks.remove(taskId) == null) return notFound()
    state.revisionNumbers.remove(taskId)
    return AidenDemoReply.empty(204)
}

internal fun AidenDemoFixtures.scheduledSettingsPayload(): Map<String, Any?> = AidenDemoJson.map(
    "revision" to "rev_settings_$scheduleSettingsRevision",
    "enabled" to scheduleSettingsEnabled,
    "defaultMode" to "llm",
    "defaultPermission" to "read-only",
    "defaultMcpEnabled" to false,
    "defaultNotify" to scheduleSettingsDefaultNotify,
    "defaultTimezone" to "America/Los_Angeles"
)

internal fun AidenDemoFixtures.updateScheduledSettings(body: JsonObject?): Map<String, Any?> {
    body?.booleanValue("enabled")?.let { if (it != scheduleSettingsEnabled) { scheduleSettingsEnabled = it; scheduleSettingsRevision++ } }
    body?.booleanValue("defaultNotify")?.let { if (it != scheduleSettingsDefaultNotify) { scheduleSettingsDefaultNotify = it; scheduleSettingsRevision++ } }
    return scheduledSettingsPayload()
}

internal fun AidenDemoFixtures.scheduledNotificationsPayload(sinceMillis: Long?): Map<String, Any?> {
    val state = demoScheduleState()
    val names = state.tasks.values.associate { task ->
        (task["id"] as? String ?: "") to (task["name"] as? String ?: "")
    }
    val notify = state.tasks.values.associate { task ->
        (task["id"] as? String ?: "") to (task["notify"] as? Boolean ?: false)
    }
    val items = runsFor(isStudio).values.flatten()
        .filter { run -> names.containsKey(run.taskId) }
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

private data class CronSpec(
    val minutes: List<Int>,
    val hours: List<Int>,
    val days: Set<Int>,
    val months: Set<Int>,
    val weekdays: Set<Int>,
    val daysWildcard: Boolean,
    val weekdaysWildcard: Boolean
)

private fun parseCronField(raw: String, min: Int, max: Int): Set<Int>? {
    if (raw.isBlank()) return null
    val values = sortedSetOf<Int>()
    for (part in raw.split(',')) {
        if (part.isEmpty()) return null
        val pieces = part.split('/')
        if (pieces.size > 2) return null
        val base = pieces[0]
        val step = if (pieces.size == 2) pieces[1].toIntOrNull() ?: return null else 1
        if (step <= 0) return null
        val range = when {
            base == "*" -> min..max
            base.contains('-') -> {
                val bounds = base.split('-')
                if (bounds.size != 2) return null
                val first = bounds[0].toIntOrNull() ?: return null
                val last = bounds[1].toIntOrNull() ?: return null
                if (first < min || last > max || first > last) return null
                first..last
            }
            else -> {
                val value = base.toIntOrNull() ?: return null
                if (value < min || value > max) return null
                value..value
            }
        }
        var value = range.first
        while (value <= range.last) {
            values.add(if (max == 7 && value == 7) 0 else value)
            value += step
        }
    }
    return values.ifEmpty { null }
}

private fun parseCron(cron: String): CronSpec? {
    val parts = cron.trim().split(Regex("\\s+"))
    if (parts.size != 5) return null
    val minutes = parseCronField(parts[0], 0, 59)?.toList() ?: return null
    val hours = parseCronField(parts[1], 0, 23)?.toList() ?: return null
    val days = parseCronField(parts[2], 1, 31) ?: return null
    val months = parseCronField(parts[3], 1, 12) ?: return null
    val weekdays = parseCronField(parts[4], 0, 7) ?: return null
    return CronSpec(
        minutes = minutes,
        hours = hours,
        days = days,
        months = months,
        weekdays = weekdays,
        daysWildcard = parts[2].trim() == "*",
        weekdaysWildcard = parts[4].trim() == "*"
    )
}

private fun cronPreview(cron: String, zone: ZoneId, start: Instant, count: Int): List<Instant>? {
    val spec = parseCron(cron) ?: return null
    val threshold = start.truncatedTo(ChronoUnit.MINUTES).plusSeconds(60)
    val result = mutableListOf<Instant>()
    var dayCursor = ZonedDateTime.ofInstant(start, zone).toLocalDate()
    var firstDay = true
    var dayCount = 0
    while (result.size < count && dayCount < 3_660) {
        val monthMatches = dayCursor.monthValue in spec.months
        val dayMatches = dayCursor.dayOfMonth in spec.days
        val weekdayMatches = (dayCursor.dayOfWeek.value % 7) in spec.weekdays
        val dateMatches = when {
            spec.daysWildcard && spec.weekdaysWildcard -> true
            spec.daysWildcard -> weekdayMatches
            spec.weekdaysWildcard -> dayMatches
            else -> dayMatches || weekdayMatches
        }
        if (monthMatches && dateMatches) {
            for (hour in spec.hours) {
                for (minute in spec.minutes) {
                    val candidate = ZonedDateTime.of(dayCursor, LocalTime.of(hour, minute), zone)
                    if (firstDay && candidate.toInstant().isBefore(threshold)) continue
                    result += candidate.toInstant()
                    if (result.size >= count) return result
                }
            }
        }
        firstDay = false
        dayCursor = dayCursor.plusDays(1)
        dayCount += 1
    }
    return result.takeIf { it.size == count }
}
