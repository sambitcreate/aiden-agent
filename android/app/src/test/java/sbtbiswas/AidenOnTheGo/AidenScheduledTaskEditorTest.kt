package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.test.runTest
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledTaskDraftSaver
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledTaskSuggestion
import sbtbiswas.AidenOnTheGo.features.scheduled.aidenPreviewDateTimeFormatter
import sbtbiswas.AidenOnTheGo.features.scheduled.aidenWorkspaceChoicesForSchedule
import sbtbiswas.AidenOnTheGo.models.AidenScheduledCadence
import sbtbiswas.AidenOnTheGo.models.AidenScheduledMcpServer
import sbtbiswas.AidenOnTheGo.models.AidenScheduledScript
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTask
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskDraft
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskDraftIssue
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskEditorController
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMode
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMutation
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMutationTransport
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskPermission
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskPresentation
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskSaveOutcome
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.models.aidenScheduledTasksUpserting
import sbtbiswas.AidenOnTheGo.models.cadence
import sbtbiswas.AidenOnTheGo.models.canBeginEdit
import sbtbiswas.AidenOnTheGo.models.mcpAccessSummary
import sbtbiswas.AidenOnTheGo.models.mcpAccessSummaryText
import sbtbiswas.AidenOnTheGo.models.nextRunInstants
import sbtbiswas.AidenOnTheGo.models.usesLegacyInheritedMcpAccess
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope
import java.io.IOException
import java.time.Instant
import java.time.ZoneId
import java.util.Locale

class AidenScheduledTaskEditorTest {
    @Test
    fun cadencePresetsParseAndGenerateCronLikeDesktopAndIos() {
        val cases = listOf(
            "*/15 * * * *" to AidenScheduledCadence.Kind.MINUTES,
            "30 * * * *" to AidenScheduledCadence.Kind.HOURLY,
            "0 8 * * *" to AidenScheduledCadence.Kind.DAILY,
            "0 9 * * 1-5" to AidenScheduledCadence.Kind.WEEKDAYS,
            "45 16 * * 5" to AidenScheduledCadence.Kind.WEEKLY,
            "15 10 1 * *" to AidenScheduledCadence.Kind.MONTHLY,
            "0 9 1,15 * *" to AidenScheduledCadence.Kind.CUSTOM
        )
        for ((cron, expectedKind) in cases) {
            val parsed = AidenScheduledCadence.parse(cron)
            assertEquals("Unexpected cadence kind for $cron", expectedKind, parsed.kind)
            assertEquals("Cron did not round-trip for $cron", cron, parsed.cronExpression)
        }

        val sundaySeven = AidenScheduledCadence.parse("0 9 * * 7")
        assertEquals(AidenScheduledCadence.Kind.WEEKLY, sundaySeven.kind)
        assertEquals(0, sundaySeven.weekday)
        assertEquals("0 9 * * 0", sundaySeven.cronExpression)

        assertEquals(AidenScheduledCadence.Kind.CUSTOM, AidenScheduledCadence.parse("+5 * * * *").kind)
        assertEquals(AidenScheduledCadence.Kind.CUSTOM, AidenScheduledCadence.parse("-0 9 * * *").kind)
        assertEquals(AidenScheduledCadence.defaultCron, AidenScheduledCadence.parse("   ").cronExpression)

        val clamped = AidenScheduledCadence(
            kind = AidenScheduledCadence.Kind.MONTHLY,
            minute = 99,
            hour = -3,
            dayOfMonth = 42
        )
        assertEquals("59 0 31 * *", clamped.cronExpression)
        assertEquals("*/2 * * * *", AidenScheduledCadence(kind = AidenScheduledCadence.Kind.MINUTES, intervalMinutes = 1).cronExpression)
        assertEquals(
            "10 10 * * 6",
            AidenScheduledCadence(kind = AidenScheduledCadence.Kind.WEEKLY, minute = 10, hour = 10, weekday = 9).cronExpression
        )

        val steppedDayOfMonth = AidenScheduledCadence.parse("0 9 */2 * *")
        assertEquals(AidenScheduledCadence.Kind.CUSTOM, steppedDayOfMonth.kind)
        assertEquals("0 9 */2 * *", steppedDayOfMonth.cronExpression)

        val manual = AidenScheduledTaskDraft.newManualDefault(timezone = "America/New_York")
        assertEquals("0 9 * * 1-5", manual.schedule)
        assertEquals("America/New_York", manual.timezone)
    }

    @Test
    fun nextRunsCoverHourlyDailyWeekdaysWeeklyMonthlyAndCustomSchedules() {
        val hourly = nextRunInstants(
            cron = "15 * * * *",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-23T12:20:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-23T13:15:00Z"),
                Instant.parse("2026-07-23T14:15:00Z"),
                Instant.parse("2026-07-23T15:15:00Z")
            ),
            hourly
        )

        val exactMinuteBoundary = nextRunInstants(
            cron = "15 * * * *",
            timezone = "UTC",
            count = 1,
            from = Instant.parse("2026-07-23T12:15:00Z")
        )
        assertEquals(listOf(Instant.parse("2026-07-23T13:15:00Z")), exactMinuteBoundary)

        val minutes = nextRunInstants(
            cron = "*/15 * * * *",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-23T12:05:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-23T12:15:00Z"),
                Instant.parse("2026-07-23T12:30:00Z"),
                Instant.parse("2026-07-23T12:45:00Z")
            ),
            minutes
        )

        val daily = nextRunInstants(
            cron = "0 9 * * *",
            timezone = "America/New_York",
            count = 3,
            from = Instant.parse("2026-07-23T12:00:01Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-23T13:00:00Z"),
                Instant.parse("2026-07-24T13:00:00Z"),
                Instant.parse("2026-07-25T13:00:00Z")
            ),
            daily
        )

        val weekdays = nextRunInstants(
            cron = "0 9 * * 1-5",
            timezone = "America/New_York",
            count = 3,
            from = Instant.parse("2026-07-23T12:00:01Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-23T13:00:00Z"),
                Instant.parse("2026-07-24T13:00:00Z"),
                Instant.parse("2026-07-27T13:00:00Z")
            ),
            weekdays
        )

        val weekly = nextRunInstants(
            cron = "45 16 * * 5",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-23T12:00:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-24T16:45:00Z"),
                Instant.parse("2026-07-31T16:45:00Z"),
                Instant.parse("2026-08-07T16:45:00Z")
            ),
            weekly
        )

        val sundaySeven = nextRunInstants(
            cron = "0 9 * * 7",
            timezone = "UTC",
            count = 1,
            from = Instant.parse("2026-07-25T12:00:00Z")
        )
        assertEquals(listOf(Instant.parse("2026-07-26T09:00:00Z")), sundaySeven)

        val monthly = nextRunInstants(
            cron = "15 10 1 * *",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-23T00:00:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-08-01T10:15:00Z"),
                Instant.parse("2026-09-01T10:15:00Z"),
                Instant.parse("2026-10-01T10:15:00Z")
            ),
            monthly
        )

        val custom = nextRunInstants(
            cron = "0 9 1,15 * *",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-23T00:00:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-08-01T09:00:00Z"),
                Instant.parse("2026-08-15T09:00:00Z"),
                Instant.parse("2026-09-01T09:00:00Z")
            ),
            custom
        )

        val sixField = nextRunInstants(
            cron = "0 0 9 * * 1-5",
            timezone = "UTC",
            count = 2,
            from = Instant.parse("2026-07-23T12:00:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-24T09:00:00Z"),
                Instant.parse("2026-07-27T09:00:00Z")
            ),
            sixField
        )

        val steppedDayOfMonth = nextRunInstants(
            cron = "0 9 */2 * *",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-24T00:00:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-25T09:00:00Z"),
                Instant.parse("2026-07-27T09:00:00Z"),
                Instant.parse("2026-07-29T09:00:00Z")
            ),
            steppedDayOfMonth
        )

        val steppedDayOfWeek = nextRunInstants(
            cron = "0 9 * * */2",
            timezone = "UTC",
            count = 3,
            from = Instant.parse("2026-07-24T00:00:00Z")
        )
        assertEquals(
            listOf(
                Instant.parse("2026-07-25T09:00:00Z"),
                Instant.parse("2026-07-26T09:00:00Z"),
                Instant.parse("2026-07-28T09:00:00Z")
            ),
            steppedDayOfWeek
        )

        val springForward = nextRunInstants(
            cron = "30 2 * * *",
            timezone = "America/New_York",
            count = 1,
            from = Instant.parse("2026-03-07T12:00:00Z")
        )
        assertEquals(listOf(Instant.parse("2026-03-09T06:30:00Z")), springForward)

        val draft = AidenScheduledTaskDraft.newManualDefault("America/New_York")
        assertEquals(
            listOf(Instant.parse("2026-07-23T13:00:00Z")),
            draft.nextRunInstants(1, Instant.parse("2026-07-23T12:00:01Z"))
        )

        assertTrue(nextRunInstants("not cron", "UTC", 3).isEmpty())
        assertTrue(nextRunInstants("0 9 * * *", "Mars/Olympus", 3).isEmpty())
        assertTrue(nextRunInstants("0 9 * * *", "UTC", 0).isEmpty())
        assertTrue(nextRunInstants("0 9 30 2 *", "UTC", 3).isEmpty())
    }

    @Test
    fun humanSummaryMatchesIosCadenceWording() {
        assertEquals("Every minute", AidenScheduledTaskPresentation.cadence("*/1 * * * *"))
        assertEquals("Every 15 minutes", AidenScheduledTaskPresentation.cadence("*/15 * * * *"))
        assertEquals("Every 2 hours", AidenScheduledTaskPresentation.cadence("0 */2 * * *"))
        assertEquals("Every hour", AidenScheduledTaskPresentation.cadence("0 * * * *"))
        assertEquals("Every hour at 1 minute past", AidenScheduledTaskPresentation.cadence("1 * * * *"))
        assertEquals("Every hour at 20 minutes past", AidenScheduledTaskPresentation.cadence("20 * * * *"))
        assertEquals("Every day at 9:00 AM", AidenScheduledTaskPresentation.cadence("0 9 * * *"))
        assertEquals("Weekdays at 4:00 PM", AidenScheduledTaskPresentation.cadence("0 16 * * 1-5"))
        assertEquals("Every Monday at 9:00 AM", AidenScheduledTaskPresentation.cadence("0 9 * * 1"))
        assertEquals("Every Sunday at 9:00 AM", AidenScheduledTaskPresentation.cadence("0 9 * * 7"))
        assertEquals("Monthly on the 1st at 9:00 AM", AidenScheduledTaskPresentation.cadence("0 9 1 * *"))
        assertEquals("Monthly on the 15th at 9:00 AM", AidenScheduledTaskPresentation.cadence("0 9 15 * *"))
        assertEquals("Monthly on the 21st at 9:00 AM", AidenScheduledTaskPresentation.cadence("0 9 21 * *"))
        assertEquals("Custom schedule", AidenScheduledTaskPresentation.cadence("0 9 1 6 *"))
        assertEquals("Custom schedule", AidenScheduledTaskPresentation.cadence("5 0 9 * * *"))
        assertEquals("Custom schedule", AidenScheduledTaskPresentation.cadence("not cron"))
    }

    @Test
    fun draftValidationMatchesIosRulesAndMcpNarrowing() {
        val draft = AidenScheduledTaskDraft.newManualDefault("UTC")
        assertEquals("Name is required.", draft.validationMessage)
        assertEquals(AidenScheduledTaskDraftIssue.NAME_REQUIRED, draft.validationIssue)

        draft.name = "Daily"
        assertEquals("Prompt is required.", draft.validationMessage)

        draft.prompt = "Summarize"
        assertNull(draft.validationMessage)

        draft.timezone = "  "
        assertEquals("Timezone is required.", draft.validationMessage)
        draft.timezone = "UTC"

        draft.cadence = AidenScheduledCadence(kind = AidenScheduledCadence.Kind.CUSTOM, customCron = "  ")
        assertEquals("Schedule is required.", draft.validationMessage)
        draft.cadence = AidenScheduledCadence()

        draft.mcpServerIds = (0 until 17).map { "mcp-$it" }.toSet()
        draft.permission = AidenScheduledTaskPermission.FULL
        assertEquals("Choose no more than 16 connectors.", draft.validationMessage)
        draft.mcpServerIds = setOf("mcp-1")

        draft.permission = AidenScheduledTaskPermission.READ_ONLY
        assertEquals("Connector access requires Full permission.", draft.validationMessage)
        draft.permission = AidenScheduledTaskPermission.FULL
        draft.workspaceId = "workspace-1"
        assertEquals("Connector access is available only without a workspace binding.", draft.validationMessage)
        draft.workspaceId = null
        assertNull(draft.validationMessage)

        val scriptDraft = AidenScheduledTaskDraft(
            name = "Backup",
            mode = AidenScheduledTaskMode.SCRIPT,
            permission = AidenScheduledTaskPermission.READ_ONLY,
            timezone = "UTC"
        )
        assertEquals("Choose a script from Aiden Agent.", scriptDraft.validationMessage)
        scriptDraft.scriptId = "script_${"s".repeat(43)}"
        assertEquals("Script tasks require Full permission.", scriptDraft.validationMessage)
        scriptDraft.permission = AidenScheduledTaskPermission.FULL
        assertNull(scriptDraft.validationMessage)

        var mcpDraft = AidenScheduledTaskDraft(
            name = "Monitor",
            prompt = "Review updates",
            timezone = "UTC",
            workspaceId = "workspace-1",
            permission = AidenScheduledTaskPermission.READ_ONLY
        )
        assertTrue(mcpDraft.setMcpServer("mcp-1", selected = true))
        assertEquals(AidenScheduledTaskPermission.FULL, mcpDraft.permission)
        assertNull(mcpDraft.workspaceId)
        assertEquals(setOf("mcp-1"), mcpDraft.mcpServerIds)
        mcpDraft.setWorkspace("workspace-2")
        assertEquals("workspace-2", mcpDraft.workspaceId)
        assertTrue(mcpDraft.mcpServerIds.isEmpty())
        assertTrue(mcpDraft.setMcpServer("mcp-1", selected = true))
        mcpDraft.applyPermission(AidenScheduledTaskPermission.READ_ONLY)
        assertEquals(AidenScheduledTaskPermission.READ_ONLY, mcpDraft.permission)
        assertTrue(mcpDraft.mcpServerIds.isEmpty())
        mcpDraft.permission = AidenScheduledTaskPermission.FULL
        repeat(AidenScheduledTaskDraft.maximumMcpServerCount) { index ->
            assertTrue(mcpDraft.setMcpServer("mcp-$index", selected = true))
        }
        assertFalse(mcpDraft.setMcpServer("mcp-over-limit", selected = true))
        assertEquals(
            AidenScheduledTaskDraft.maximumMcpServerCount,
            mcpDraft.mcpServerIds.size
        )
    }

    @Test
    fun legacyFullNoWorkspaceTaskFreezesExactConnectorInventory() {
        val legacy = task(
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.FULL,
            workspaceId = null,
            mcpServerIds = null
        )
        assertTrue(legacy.usesLegacyInheritedMcpAccess)
        assertEquals("All enabled connectors (legacy)", legacy.mcpAccessSummary)
        assertFalse(legacy.canBeginEdit(hasCurrentMcpInventory = false))
        assertTrue(legacy.canBeginEdit(hasCurrentMcpInventory = true))

        val unresolved = AidenScheduledTaskDraft.fromTask(legacy, currentMcpServers = null)
        assertFalse(unresolved.hasResolvedMcpScope)
        assertEquals(
            "Refresh the enabled connectors before reviewing this legacy task.",
            unresolved.validationMessage
        )
        assertEquals(
            "Refresh the enabled connectors before reviewing this legacy task.",
            unresolved.reviewValidationMessage(replacing = legacy, currentMcpServers = null)
        )
        assertNull(unresolved.mutation.mcpServerIds)

        val enabled = listOf(
            AidenScheduledMcpServer(id = "mcp-linear", name = "Linear"),
            AidenScheduledMcpServer(id = "mcp-github", name = "GitHub")
        )
        val resolved = AidenScheduledTaskDraft.fromTask(legacy, currentMcpServers = enabled)
        assertTrue(resolved.hasResolvedMcpScope)
        assertNull(resolved.reviewValidationMessage(replacing = legacy, currentMcpServers = enabled))
        assertEquals(listOf("mcp-github", "mcp-linear"), resolved.mutation.mcpServerIds)
        assertEquals("GitHub, Linear", resolved.mcpAccessReviewSummary(enabled))

        val noServers = AidenScheduledTaskDraft.fromTask(legacy, currentMcpServers = emptyList())
        assertEquals(emptyList<String>(), noServers.mutation.mcpServerIds)

        val stale = resolved.copy()
        stale.mcpServerIds = setOf("mcp-stale")
        assertEquals(
            "Remove unavailable connectors before reviewing this task.",
            stale.reviewValidationMessage(
                replacing = null,
                currentMcpServers = listOf(AidenScheduledMcpServer("mcp-current", "Current"))
            )
        )
        assertEquals(
            "Unavailable connection: mcp-stale",
            stale.mcpAccessReviewSummary(emptyList())
        )
        assertEquals(
            "Refresh the enabled connectors before reviewing connector access.",
            stale.reviewValidationMessage(replacing = null, currentMcpServers = null)
        )
        assertTrue(stale.setMcpServer("mcp-stale", selected = false))
        assertNull(stale.reviewValidationMessage(replacing = null, currentMcpServers = emptyList()))
    }

    @Test
    fun mutationEncodesOnlyTheThirteenAllowedKeysAndTrimmedValues() {
        val draft = AidenScheduledTaskDraft(
            name = "  Daily brief  ",
            prompt = "  Summarize changes  ",
            cadence = AidenScheduledCadence(
                kind = AidenScheduledCadence.Kind.DAILY,
                hour = 8,
                minute = 30
            ),
            timezone = " UTC ",
            workspaceId = "workspace-1",
            providerId = "provider-1",
            modelId = "model-1",
            notify = false
        )
        val mutation = draft.mutation
        assertEquals("Daily brief", mutation.name)
        assertEquals("30 8 * * *", mutation.schedule)
        assertEquals("UTC", mutation.timezone)
        assertEquals("Summarize changes", mutation.prompt)
        assertEquals("workspace-1", mutation.workspaceId)
        assertEquals("provider-1", mutation.providerId)
        assertEquals("model-1", mutation.modelId)
        assertEquals(false, mutation.notify)
        assertTrue(mutation.confirmedForeground)

        val json = Json { encodeDefaults = true; explicitNulls = false }
        val encodedObject = Json.parseToJsonElement(
            json.encodeToString(AidenScheduledTaskMutation.serializer(), mutation)
        ).jsonObject
        assertEquals(
            setOf(
                "name",
                "schedule",
                "timezone",
                "mode",
                "permission",
                "confirmedForeground",
                "workspaceId",
                "providerId",
                "modelId",
                "mcpServerIds",
                "prompt",
                "notify"
            ),
            encodedObject.keys
        )

        val defaultMutation = AidenScheduledTaskDraft(
            name = "Daily",
            prompt = "Summarize",
            timezone = "UTC"
        ).mutation
        val defaultEncoded = Json.parseToJsonElement(
            json.encodeToString(AidenScheduledTaskMutation.serializer(), defaultMutation)
        ).jsonObject
        assertFalse(defaultEncoded.containsKey("workspaceId"))
        assertFalse(defaultEncoded.containsKey("providerId"))
        assertFalse(defaultEncoded.containsKey("modelId"))
        assertFalse(defaultEncoded.containsKey("scriptId"))
        assertFalse(defaultEncoded.containsKey("enabled"))
        assertFalse(defaultEncoded.containsKey("botId"))
        assertFalse(defaultEncoded.containsKey("preScript"))

        val scriptDraft = AidenScheduledTaskDraft(
            name = "Backup",
            mode = AidenScheduledTaskMode.SCRIPT,
            permission = AidenScheduledTaskPermission.FULL,
            timezone = "UTC",
            scriptId = "script_${"s".repeat(43)}",
            prompt = "ignored",
            mcpServerIds = setOf("mcp-1")
        )
        assertNull(scriptDraft.mutation.prompt)
        assertNull(scriptDraft.mutation.mcpServerIds)
        assertNull(scriptDraft.mutation.providerId)
        assertNull(scriptDraft.mutation.modelId)
        assertEquals(scriptDraft.scriptId, scriptDraft.mutation.scriptId)

        val scriptEncoded = Json.parseToJsonElement(
            json.encodeToString(AidenScheduledTaskMutation.serializer(), scriptDraft.mutation)
        ).jsonObject
        val allowedKeys = setOf(
            "name", "schedule", "timezone", "mode", "permission", "confirmedForeground",
            "workspaceId", "providerId", "modelId", "mcpServerIds", "scriptId", "prompt", "notify"
        )
        assertEquals(allowedKeys, (encodedObject.keys + scriptEncoded.keys))
        assertTrue((encodedObject.keys + scriptEncoded.keys).all { it in allowedKeys })
        for (removed in listOf("botId", "preScript", "postScript", "enabled")) {
            assertFalse("Mutation must not encode $removed", encodedObject.containsKey(removed))
            assertFalse("Mutation must not encode $removed", scriptEncoded.containsKey(removed))
        }
    }

    @Test
    fun previewFormatterHonorsLocaleAndAndroid24HourSetting() {
        val instant = Instant.parse("2026-08-30T16:05:00Z")
        val zone = ZoneId.of("UTC")
        val twelveHour = aidenPreviewDateTimeFormatter(Locale.US, is24Hour = false).withZone(zone).format(instant)
        assertTrue(twelveHour.contains("4:05"))
        assertTrue(twelveHour.contains("PM"))
        assertFalse(twelveHour.contains(" at "))

        val twentyFourHour = aidenPreviewDateTimeFormatter(Locale.US, is24Hour = true).withZone(zone).format(instant)
        assertTrue(twentyFourHour.contains("16:05"))
        assertFalse(twentyFourHour.contains("PM"))
        assertFalse(twentyFourHour.contains(" at "))

        val german24 = aidenPreviewDateTimeFormatter(Locale.GERMANY, is24Hour = true).withZone(zone).format(instant)
        assertTrue(german24.contains("16:05"))
        assertFalse(german24.contains("PM"))
    }

    @Test
    fun createAndEditMutationsUseTransportAndIdempotencyKeys() = runTest {
        val transport = FakeTransport()
        val created = task(id = "task_new", revision = "rev_new", name = "Daily brief")
        transport.createResult = created
        val createDraft = validDraft().apply {
            name = " Daily brief "
            prompt = " Summarize "
        }
        val createController = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null,
            makeKey = { "key-create-1" }
        )
        val createOutcome = createController.save(createDraft)
        assertTrue(createOutcome is AidenScheduledTaskSaveOutcome.Saved)
        assertEquals(created, (createOutcome as AidenScheduledTaskSaveOutcome.Saved).task)
        assertEquals(1, transport.createCalls.size)
        val (createMutation, createKey) = transport.createCalls.single()
        assertEquals("key-create-1", createKey)
        assertEquals("Daily brief", createMutation.name)
        assertEquals("Summarize", createMutation.prompt)
        assertTrue(createMutation.confirmedForeground)
        assertNull(createController.errorMessage)
        assertFalse(createController.isSaving)

        val baseline = task(id = "task_1", revision = "rev_1", name = "Morning")
        val updated = baseline.copy(name = "Morning brief", revision = "rev_2")
        transport.updateResult = updated
        val editDraft = AidenScheduledTaskDraft.fromTask(baseline, currentMcpServers = null).apply {
            name = "Morning brief"
            cadence = AidenScheduledCadence(
                kind = AidenScheduledCadence.Kind.WEEKDAYS,
                hour = 8,
                minute = 15
            )
        }
        val editController = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = baseline,
            currentMcpServers = null,
            makeKey = { "key-edit-1" }
        )
        val before = listOf(baseline, task(id = "task_2", revision = "rev_other", name = "Other"))
        val editOutcome = editController.save(editDraft)
        assertTrue(editOutcome is AidenScheduledTaskSaveOutcome.Saved)
        assertEquals(1, transport.updateCalls.size)
        val updateCall = transport.updateCalls.single()
        assertEquals("task_1", updateCall.id)
        assertEquals("rev_1", updateCall.revision)
        assertEquals("key-edit-1", updateCall.idempotencyKey)
        assertEquals("15 8 * * 1-5", updateCall.mutation.schedule)
        assertEquals("Morning brief", updateCall.mutation.name)
        val after = aidenScheduledTasksUpserting(
            before,
            (editOutcome as AidenScheduledTaskSaveOutcome.Saved).task
        )
        assertEquals(2, after.size)
        assertEquals(listOf("task_2", "task_1"), after.map { it.id })
        assertEquals("rev_2", after.first { it.id == "task_1" }.revision)
    }

    @Test
    fun failedMutationsRollBackAndRetryIdempotencyKeysFollowAmbiguity() = runTest {
        val baseline = task(id = "task_1", revision = "rev_1", name = "Morning")
        val transport = FakeTransport()
        transport.createFailure = IOException("network dropped")
        val keys = ArrayDeque(listOf("key-1", "key-2", "key-3"))
        val controller = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null,
            makeKey = { keys.removeFirst() }
        )
        val draft = validDraft()
        val draftSnapshot = draft.copy()
        val first = controller.save(draft)
        assertTrue(first is AidenScheduledTaskSaveOutcome.Failed)
        val firstFailure = first as AidenScheduledTaskSaveOutcome.Failed
        assertEquals("network dropped", firstFailure.message)
        assertTrue(firstFailure.ambiguous)
        assertEquals("network dropped", controller.errorMessage)
        assertEquals(draftSnapshot, draft)
        assertFalse(controller.isSaving)

        val second = controller.save(draft)
        assertTrue(second is AidenScheduledTaskSaveOutcome.Failed)
        assertEquals(2, transport.createCalls.size)
        assertEquals(transport.createCalls[0].second, transport.createCalls[1].second)

        transport.createFailure = null
        transport.createResult = task(id = "task_created", revision = "rev_created", name = "Daily")
        val third = controller.save(draft)
        assertTrue(third is AidenScheduledTaskSaveOutcome.Saved)
        assertEquals(3, transport.createCalls.size)
        assertEquals("key-1", transport.createCalls[2].second)

        transport.createFailure = serverError(AidenRemoteErrorCode.INVALID_REQUEST)
        val nextDraft = draft.copy(name = "Daily 2")
        val rejected = controller.save(nextDraft)
        assertTrue(rejected is AidenScheduledTaskSaveOutcome.Failed)
        assertFalse((rejected as AidenScheduledTaskSaveOutcome.Failed).ambiguous)
        val rejectedKey = transport.createCalls.last().second
        assertEquals("key-2", rejectedKey)
        transport.createFailure = null
        val retried = controller.save(nextDraft)
        assertTrue(retried is AidenScheduledTaskSaveOutcome.Saved)
        assertEquals("key-3", transport.createCalls.last().second)
        assertNotEquals(rejectedKey, transport.createCalls.last().second)

        val updateTransport = FakeTransport()
        updateTransport.updateFailure = IOException("offline")
        val editController = AidenScheduledTaskEditorController(
            transport = updateTransport,
            replacing = baseline,
            currentMcpServers = null,
            makeKey = { "edit-key" }
        )
        val editDraft = AidenScheduledTaskDraft.fromTask(baseline, null).apply {
            name = "Changed on phone"
        }
        val editFailure = editController.save(editDraft)
        assertTrue(editFailure is AidenScheduledTaskSaveOutcome.Failed)
        assertEquals("offline", editController.errorMessage)
        assertEquals("Morning", baseline.name)
        assertEquals(1, updateTransport.updateCalls.size)
        assertEquals(editDraft, AidenScheduledTaskDraft.fromTask(baseline, null).copy(name = "Changed on phone"))
        assertFalse(editController.isSaving)
    }

    @Test
    fun rejectedCreateKeysSurviveControllerRecreationUntilDefinitiveResult() = runTest {
        val transport = FakeTransport()
        transport.createFailure = IOException("network dropped")
        val keyStore = mutableMapOf<String, String>()
        val generated = ArrayDeque(listOf("key-1", "key-2", "key-3"))
        val draft = validDraft()
        val first = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null,
            makeKey = { generated.removeFirst() },
            idempotencyKeys = keyStore
        )
        val firstOutcome = first.save(draft)
        assertTrue(firstOutcome is AidenScheduledTaskSaveOutcome.Failed)
        assertTrue((firstOutcome as AidenScheduledTaskSaveOutcome.Failed).ambiguous)
        assertEquals(1, keyStore.size)

        // Recomposition recreates the controller after the inventory refresh; the
        // retained key must still be reused so a retry cannot create a duplicate.
        transport.createFailure = null
        transport.createResult = task(id = "task_created", revision = "rev_created", name = "Daily")
        val recreated = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null,
            makeKey = { generated.removeFirst() },
            idempotencyKeys = keyStore
        )
        val retried = recreated.save(draft)
        assertTrue(retried is AidenScheduledTaskSaveOutcome.Saved)
        assertEquals("key-1", transport.createCalls.last().second)
        assertTrue(keyStore.isEmpty())
        assertEquals(2, transport.createCalls.size)
    }

    @Test
    fun validationAccessAndUnavailableTransportBlockSaveWithoutMutation() = runTest {
        val transport = FakeTransport()
        val invalidDraft = AidenScheduledTaskDraft.newManualDefault("UTC")
        val controller = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null
        )
        val invalid = controller.save(invalidDraft)
        assertTrue(invalid is AidenScheduledTaskSaveOutcome.Failed)
        val invalidFailure = invalid as AidenScheduledTaskSaveOutcome.Failed
        assertEquals(AidenScheduledTaskDraftIssue.NAME_REQUIRED, invalidFailure.issue)
        assertEquals("Name is required.", controller.errorMessage)
        assertTrue(transport.createCalls.isEmpty())
        assertTrue(transport.updateCalls.isEmpty())

        val noWrite = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null,
            canWrite = false
        )
        val noWriteOutcome = noWrite.save(validDraft())
        assertTrue(noWriteOutcome is AidenScheduledTaskSaveOutcome.Failed)
        assertEquals(
            "Schedule write access is required to change scheduled tasks.",
            noWrite.errorMessage
        )
        assertTrue(transport.createCalls.isEmpty())

        val unavailable = AidenScheduledTaskEditorController(
            transport = null,
            replacing = null,
            currentMcpServers = null
        )
        val unavailableOutcome = unavailable.save(validDraft())
        assertTrue(unavailableOutcome is AidenScheduledTaskSaveOutcome.Failed)
        assertEquals(
            "Connect to your paired desktop to save this scheduled task.",
            unavailable.errorMessage
        )

        val legacy = task(
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.FULL,
            workspaceId = null,
            mcpServerIds = null
        )
        val legacyDraft = AidenScheduledTaskDraft.fromTask(legacy, currentMcpServers = null)
        val legacyController = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = legacy,
            currentMcpServers = null
        )
        val legacyOutcome = legacyController.save(legacyDraft)
        assertTrue(legacyOutcome is AidenScheduledTaskSaveOutcome.Failed)
        assertEquals(
            AidenScheduledTaskDraftIssue.MCP_INVENTORY_REQUIRED,
            (legacyOutcome as AidenScheduledTaskSaveOutcome.Failed).issue
        )
        assertTrue(transport.updateCalls.isEmpty())

        val inventory = listOf(AidenScheduledMcpServer("mcp-1", "GitHub"))
        val resolvedDraft = AidenScheduledTaskDraft.fromTask(legacy, currentMcpServers = inventory)
        val resolvedController = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = legacy,
            currentMcpServers = inventory
        )
        transport.updateResult = legacy.copy(revision = "rev_legacy_2")
        val resolvedOutcome = resolvedController.save(resolvedDraft)
        assertTrue(resolvedOutcome is AidenScheduledTaskSaveOutcome.Saved)
        assertEquals(listOf("mcp-1"), transport.updateCalls.single().mutation.mcpServerIds)
    }

    @Test
    fun optionalTransportInventoryAndPreviewMethodsLoadThroughController() = runTest {
        val transport = FakeTransport().apply {
            previewResult = listOf(Instant.parse("2026-08-01T09:00:00Z"))
            scriptsResult = listOf(AidenScheduledScript("script_${"s".repeat(43)}", "daily.sh"))
            mcpServersResult = listOf(AidenScheduledMcpServer("mcp-1", "GitHub"))
        }
        val controller = AidenScheduledTaskEditorController(
            transport = transport,
            replacing = null,
            currentMcpServers = null
        )
        assertEquals(transport.previewResult, controller.previewSchedule("0 9 * * *", "UTC", 3))
        assertEquals(transport.scriptsResult, controller.loadScripts("workspace-1"))
        assertEquals(transport.mcpServersResult, controller.loadMcpServers())
        assertEquals("workspace-1", transport.lastScriptsWorkspaceId)

        val minimal = object : AidenScheduledTaskMutationTransport {
            override suspend fun createTask(
                mutation: AidenScheduledTaskMutation,
                idempotencyKey: String
            ): AidenScheduledTask = task()

            override suspend fun updateTask(
                id: String,
                revision: String,
                mutation: AidenScheduledTaskMutation,
                idempotencyKey: String
            ): AidenScheduledTask = task(id = id, revision = revision)
        }
        val minimalController = AidenScheduledTaskEditorController(
            transport = minimal,
            replacing = null,
            currentMcpServers = null
        )
        assertNull(minimalController.previewSchedule("0 9 * * *", "UTC", 3))
        assertNull(minimalController.loadScripts(null))
        assertNull(minimalController.loadMcpServers())
    }

    @Test
    fun workspaceChoicesHideNoWorkspaceRecordsExceptTheBoundOne() {
        fun workspace(
            id: String,
            name: String,
            permission: AidenWorkspacePermission = AidenWorkspacePermission.FULL,
            noWorkspace: Boolean = false
        ) = AidenWorkspace(
            id = id,
            name = name,
            permission = permission,
            noWorkspace = noWorkspace,
            revision = "rev_$id"
        )

        val choices = listOf(
            workspace("w1", "Aiden", AidenWorkspacePermission.FULL),
            workspace("w-ask", "Ask", AidenWorkspacePermission.ASK),
            workspace("w-none", "None", AidenWorkspacePermission.NONE),
            workspace("default", "Chats", noWorkspace = true),
            workspace("hidden-keep", "Hidden kept", noWorkspace = true)
        )
        assertEquals(
            listOf("w1", "w-ask", "hidden-keep"),
            aidenWorkspaceChoicesForSchedule(choices, keeping = "hidden-keep").map { it.id }
        )
        assertEquals(
            listOf("w1", "w-ask"),
            aidenWorkspaceChoicesForSchedule(choices, keeping = null).map { it.id }
        )
        assertEquals(
            listOf("w1", "w-ask"),
            aidenWorkspaceChoicesForSchedule(choices, keeping = "w-none").map { it.id }
        )
    }

    @Test
    fun draftSavedStateRoundTripsAllFieldsAndTracksDirtyState() {
        val initial = AidenScheduledTaskDraft(
            name = "Morning check",
            prompt = "Review PRs",
            cadence = AidenScheduledCadence(
                kind = AidenScheduledCadence.Kind.WEEKLY,
                intervalMinutes = 20,
                minute = 45,
                hour = 16,
                weekday = 5,
                dayOfMonth = 12,
                customCron = "45 16 * * 5"
            ),
            timezone = "America/New_York",
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.FULL,
            workspaceId = null,
            providerId = "anthropic",
            modelId = "claude-sonnet",
            mcpServerIds = setOf("mcp-linear", "mcp-github"),
            scriptId = null,
            notify = false,
            hasResolvedMcpScope = true
        )

        val encoded = initial.toSavedStateJson()
        val restored = AidenScheduledTaskDraft.fromSavedStateJson(encoded)
        assertEquals(initial, restored)
        assertEquals(initial, AidenScheduledTaskDraftSaver.restore(encoded))
        assertNull(AidenScheduledTaskDraft.fromSavedStateJson("{not valid json"))
        assertNull(AidenScheduledTaskDraftSaver.restore("corrupted"))

        assertFalse(initial.isDirtyComparedTo(restored!!))
        val edited = initial.copy(name = "Updated name")
        assertTrue(edited.isDirtyComparedTo(initial))
        assertFalse(edited.copy(name = "Morning check").isDirtyComparedTo(initial))
        assertTrue(initial.copy(cadence = initial.cadence.copy(hour = 10)).isDirtyComparedTo(initial))
        assertTrue(initial.copy(notify = true).isDirtyComparedTo(initial))
    }

    @Test
    fun localizedConnectorSummariesAndSuggestionsUseResourceOverrides() {
        val emptyDraft = AidenScheduledTaskDraft.newManualDefault("UTC")
        assertEquals(
            "Aucun connecteur",
            emptyDraft.mcpAccessReviewSummary(
                currentMcpServers = emptyList(),
                noConnectorsLabel = "Aucun connecteur",
                unavailableConnectionFormat = { id -> "Connexion indisponible : $id" }
            )
        )

        val staleDraft = emptyDraft.copy(
            permission = AidenScheduledTaskPermission.FULL,
            mcpServerIds = setOf("mcp-known", "mcp-missing")
        )
        assertEquals(
            "GitHub, Connexion indisponible : mcp-missing",
            staleDraft.mcpAccessReviewSummary(
                currentMcpServers = listOf(AidenScheduledMcpServer("mcp-known", "GitHub")),
                noConnectorsLabel = "Aucun connecteur",
                unavailableConnectionFormat = { id -> "Connexion indisponible : $id" }
            )
        )

        val legacyTask = task(
            mode = AidenScheduledTaskMode.LLM,
            permission = AidenScheduledTaskPermission.FULL,
            workspaceId = null,
            mcpServerIds = null
        )
        assertEquals(
            "Tous (ancien)",
            legacyTask.mcpAccessSummaryText(
                legacyAllLabel = "Tous (ancien)",
                noneLabel = "Aucun",
                selectedCountLabel = { "$it choisis" }
            )
        )
        val scopedTask = legacyTask.copy(mcpServerIds = listOf("a", "b"))
        assertEquals(
            "2 choisis",
            scopedTask.mcpAccessSummaryText(
                legacyAllLabel = "Tous (ancien)",
                noneLabel = "Aucun",
                selectedCountLabel = { "$it choisis" }
            )
        )

        assertNotEquals(0, AidenScheduledTaskSuggestion.DEFAULT_ASK_AIDEN_PROMPT_RES)
        assertEquals(3, AidenScheduledTaskSuggestion.ALL.map { it.titleRes }.distinct().size)
        assertEquals(3, AidenScheduledTaskSuggestion.ALL.map { it.prefillPromptRes }.distinct().size)
        assertTrue(
            AidenScheduledTaskSuggestion.ALL.all {
                it.titleRes != 0 && it.cadenceLabelRes != 0 && it.subtitleRes != 0 && it.prefillPromptRes != 0
            }
        )
    }

    private fun validDraft() = AidenScheduledTaskDraft(
        name = "Daily",
        prompt = "Summarize",
        cadence = AidenScheduledCadence(
            kind = AidenScheduledCadence.Kind.WEEKDAYS,
            hour = 9,
            minute = 0
        ),
        timezone = "UTC"
    )

    private fun task(
        id: String = "task_1",
        revision: String = "rev_task_1",
        name: String = "Daily",
        enabled: Boolean = true,
        schedule: String = "0 9 * * 1-5",
        timezone: String = "UTC",
        mode: AidenScheduledTaskMode = AidenScheduledTaskMode.LLM,
        permission: AidenScheduledTaskPermission = AidenScheduledTaskPermission.READ_ONLY,
        workspaceId: String? = null,
        mcpServerIds: List<String>? = null,
        scriptId: String? = null,
        prompt: String? = "Summarize"
    ) = AidenScheduledTask(
        id = id,
        revision = revision,
        name = name,
        enabled = enabled,
        schedule = schedule,
        timezone = timezone,
        mode = mode,
        permission = permission,
        workspaceId = workspaceId,
        mcpServerIds = mcpServerIds,
        scriptId = scriptId,
        prompt = prompt,
        notify = true,
        running = false,
        createdAt = Instant.parse("2026-01-01T00:00:00Z"),
        updatedAt = Instant.parse("2026-01-01T00:00:00Z")
    )

    private fun serverError(code: AidenRemoteErrorCode) = AidenRemoteClientException.Server(
        statusCode = 400,
        body = AidenRemoteErrorEnvelope.Body(
            code = code,
            message = "Rejected",
            requestId = "req_1",
            retryable = false
        )
    )

    private data class UpdateCall(
        val id: String,
        val revision: String,
        val mutation: AidenScheduledTaskMutation,
        val idempotencyKey: String
    )

    private class FakeTransport : AidenScheduledTaskMutationTransport {
        val createCalls = mutableListOf<Pair<AidenScheduledTaskMutation, String>>()
        val updateCalls = mutableListOf<UpdateCall>()
        var createFailure: Exception? = null
        var updateFailure: Exception? = null
        var createResult: AidenScheduledTask = createFallbackTask("created")
        var updateResult: AidenScheduledTask = createFallbackTask("updated")
        var previewResult: List<Instant>? = null
        var scriptsResult: List<AidenScheduledScript>? = null
        var mcpServersResult: List<AidenScheduledMcpServer>? = null
        var lastScriptsWorkspaceId: String? = null

        override suspend fun createTask(
            mutation: AidenScheduledTaskMutation,
            idempotencyKey: String
        ): AidenScheduledTask {
            createCalls += mutation to idempotencyKey
            createFailure?.let { throw it }
            return createResult
        }

        override suspend fun updateTask(
            id: String,
            revision: String,
            mutation: AidenScheduledTaskMutation,
            idempotencyKey: String
        ): AidenScheduledTask {
            updateCalls += UpdateCall(id, revision, mutation, idempotencyKey)
            updateFailure?.let { throw it }
            return updateResult
        }

        override suspend fun previewSchedule(cron: String, timezone: String, count: Int): List<Instant>? =
            previewResult

        override suspend fun loadScripts(workspaceId: String?): List<AidenScheduledScript>? {
            lastScriptsWorkspaceId = workspaceId
            return scriptsResult
        }

        override suspend fun loadMcpServers(): List<AidenScheduledMcpServer>? = mcpServersResult

        private companion object {
            fun createFallbackTask(name: String) = AidenScheduledTask(
                id = "task_${name.lowercase()}",
                revision = "rev_${name.lowercase()}",
                name = name,
                enabled = true,
                schedule = "0 9 * * 1-5",
                timezone = "UTC",
                mode = AidenScheduledTaskMode.LLM,
                permission = AidenScheduledTaskPermission.READ_ONLY,
                prompt = "Summarize",
                notify = true,
                running = false,
                createdAt = Instant.parse("2026-01-01T00:00:00Z"),
                updatedAt = Instant.parse("2026-01-01T00:00:00Z")
            )
        }
    }
}
