package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.serialization.json.JsonObject
import java.time.Instant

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
    val prompt: String?,
    val scriptId: String?,
    val mcpServerIds: List<String>?,
    val lastRunAt: Instant?,
    val lastResult: String?,
    val nextRunAt: Instant?
)

internal fun AidenDemoFixtures.taskFixtures(): List<TaskFixture> {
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

internal fun AidenDemoFixtures.scheduledTasksPayload(): Map<String, Any?> {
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

internal fun AidenDemoFixtures.scheduledTaskPayload(taskId: String): Map<String, Any?>? {
    val tasks = (scheduledTasksPayload()["tasks"] as? List<*>)?.filterIsInstance<Map<String, Any?>>().orEmpty()
    return tasks.firstOrNull { it["id"] == taskId }
}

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
        (run.errorCode?.let { run.summary } ?: run.summary)?.let { payload["summary"] = it }
        run.errorCode?.let { payload["errorCode"] = it }
        payload
    }
    return AidenDemoJson.map("runs" to runs)
}

internal fun AidenDemoFixtures.scheduledTaskAction(taskId: String, action: String): AidenDemoReply? {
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
    if (scheduledTaskPayload(taskId) == null) return notFound()
    scheduledTaskEnabled[taskId] = false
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
