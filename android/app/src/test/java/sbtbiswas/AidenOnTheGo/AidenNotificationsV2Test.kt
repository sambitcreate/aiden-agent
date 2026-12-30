package sbtbiswas.AidenOnTheGo

import android.content.ComponentName
import android.content.ContextWrapper
import android.content.Intent
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.features.chat.aidenSingleQuestionQuickReplyId
import sbtbiswas.AidenOnTheGo.models.AidenPendingQuestion
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestion
import sbtbiswas.AidenOnTheGo.notifications.AidenActiveRunService
import sbtbiswas.AidenOnTheGo.notifications.AidenActiveRunServiceCoordinator
import sbtbiswas.AidenOnTheGo.notifications.AidenLiveUpdate
import sbtbiswas.AidenOnTheGo.notifications.AidenLiveUpdateCritical
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationAction
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionContract
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionDispatcher
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionParser
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionReceiver
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationActionResult
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferences
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferencesStore
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.notifications.AidenScheduledRunNotifier
import sbtbiswas.AidenOnTheGo.notifications.AgentRunActivityStatus
import sbtbiswas.AidenOnTheGo.notifications.aidenRedactedPublicSummary
import java.io.File
import java.time.Instant
import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class AidenNotificationsV2Test {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private fun redactionResolver(): (Int) -> String = { res ->
        when (res) {
            R.string.notification_v2_redacted_title -> "Aiden"
            R.string.notification_v2_redacted_run_in_progress -> "Run in progress"
            R.string.notification_v2_redacted_needs_attention -> "Needs your attention"
            R.string.notification_v2_redacted_run_finished -> "Run finished"
            else -> error("unexpected redaction string resource: $res")
        }
    }

    private fun liveResolver(): (Int) -> String = { res ->
        when (res) {
            R.string.notification_v2_live_running -> "Running"
            R.string.notification_v2_live_needs_you -> "Needs you"
            R.string.notification_v2_live_done -> "Done"
            R.string.notification_v2_live_failed -> "Failed"
            R.string.notification_v2_live_stopped -> "Stopped"
            else -> error("unexpected live update string resource: $res")
        }
    }

    // --- Preferences ---

    @Test
    fun preferencesDefaultToPrivacyFirstWithAllCategoriesOn() {
        val preferences = AidenNotificationPreferences()
        assertTrue(preferences.hideSensitiveOnLockScreen)
        assertTrue(preferences.approvalsAndQuestionsEnabled)
        assertTrue(preferences.finishedRunsEnabled)
        assertTrue(preferences.botRoutinesEnabled)
        assertTrue(preferences.liveUpdatesEnabled)
    }

    @Test
    fun categoryTogglesGateOnlyTheirOwnStatuses() {
        val noLive = AidenNotificationPreferences(liveUpdatesEnabled = false)
        assertFalse(noLive.allows(AgentRunActivityStatus.STARTING))
        assertFalse(noLive.allows(AgentRunActivityStatus.THINKING))
        assertFalse(noLive.allows(AgentRunActivityStatus.USING_TOOL))
        assertFalse(noLive.allows(AgentRunActivityStatus.RESPONDING))
        assertTrue(noLive.allows(AgentRunActivityStatus.WAITING_FOR_APPROVAL))
        assertTrue(noLive.allows(AgentRunActivityStatus.WAITING_FOR_ANSWER))
        assertTrue(noLive.allows(AgentRunActivityStatus.COMPLETE))

        val noApprovals = AidenNotificationPreferences(approvalsAndQuestionsEnabled = false)
        assertFalse(noApprovals.allows(AgentRunActivityStatus.WAITING_FOR_APPROVAL))
        assertFalse(noApprovals.allows(AgentRunActivityStatus.WAITING_FOR_ANSWER))
        assertTrue(noApprovals.allows(AgentRunActivityStatus.THINKING))
        assertTrue(noApprovals.allows(AgentRunActivityStatus.COMPLETE))

        val noFinished = AidenNotificationPreferences(finishedRunsEnabled = false)
        assertFalse(noFinished.allows(AgentRunActivityStatus.COMPLETE))
        assertTrue(noFinished.allows(AgentRunActivityStatus.FAILED))
        assertFalse(noFinished.allows(AgentRunActivityStatus.CANCELLED))
        assertTrue(noFinished.allows(AgentRunActivityStatus.RUNNING_COMMAND))
        assertTrue(noFinished.allows(AgentRunActivityStatus.WAITING_FOR_ANSWER))

        val noFailed = AidenNotificationPreferences(runFailedEnabled = false)
        assertFalse(noFailed.allows(AgentRunActivityStatus.FAILED))
        assertTrue(noFailed.allows(AgentRunActivityStatus.COMPLETE))
        assertTrue(noFailed.allows(AgentRunActivityStatus.CANCELLED))

        val neitherFinishedNorFailed = AidenNotificationPreferences(
            finishedRunsEnabled = false,
            runFailedEnabled = false
        )
        assertFalse(neitherFinishedNorFailed.allows(AgentRunActivityStatus.COMPLETE))
        assertFalse(neitherFinishedNorFailed.allows(AgentRunActivityStatus.CANCELLED))
        assertFalse(neitherFinishedNorFailed.allows(AgentRunActivityStatus.FAILED))
    }

    @Test
    fun storeLoadsDefaultsAndRoundTripsUpdatesOnIoDispatcher() {
        val dir = tempFolder.newFolder("preferences-roundtrip")
        runBlocking {
            val store = AidenNotificationPreferencesStore(dir)
            store.awaitLoaded()
            assertEquals(AidenNotificationPreferences(), store.preferences.value)

            val updated = store.update {
                it.copy(
                    hideSensitiveOnLockScreen = false,
                    approvalsAndQuestionsEnabled = false,
                    liveUpdatesEnabled = false
                )
            }
            assertFalse(updated.hideSensitiveOnLockScreen)
            assertEquals(updated, store.preferences.value)
            store.flush()
            store.close()
        }

        val file = File(dir, AidenNotificationPreferencesStore.FILE_NAME)
        assertTrue(file.isFile)
        assertTrue(file.length() in 1..AidenNotificationPreferencesStore.MAXIMUM_BYTES)

        runBlocking {
            val reloaded = AidenNotificationPreferencesStore(dir)
            reloaded.awaitLoaded()
            val value = reloaded.preferences.value
            assertFalse(value.hideSensitiveOnLockScreen)
            assertFalse(value.approvalsAndQuestionsEnabled)
            assertFalse(value.liveUpdatesEnabled)
            assertTrue(value.finishedRunsEnabled)
            assertTrue(value.botRoutinesEnabled)
            reloaded.close()
        }
    }

    @Test
    fun storeRecoversFromACorruptFileAndPersistsTheNextUpdate() {
        val dir = tempFolder.newFolder("preferences-corrupt")
        val file = File(dir, AidenNotificationPreferencesStore.FILE_NAME)
        file.writeText("{ not valid json", Charsets.UTF_8)

        runBlocking {
            val store = AidenNotificationPreferencesStore(dir)
            store.awaitLoaded()
            assertEquals(AidenNotificationPreferences(), store.preferences.value)
            store.update { it.copy(botRoutinesEnabled = false) }
            store.flush()
            store.close()
        }

        runBlocking {
            val reloaded = AidenNotificationPreferencesStore(dir)
            reloaded.awaitLoaded()
            assertFalse(reloaded.preferences.value.botRoutinesEnabled)
            assertTrue(reloaded.preferences.value.hideSensitiveOnLockScreen)
            reloaded.close()
        }
    }

    @Test
    fun storeIgnoresACorruptFileOverThe64KiBCap() {
        val dir = tempFolder.newFolder("preferences-oversized")
        val file = File(dir, AidenNotificationPreferencesStore.FILE_NAME)
        file.writeBytes(ByteArray((AidenNotificationPreferencesStore.MAXIMUM_BYTES + 1).toInt()) { 'x'.code.toByte() })

        runBlocking {
            val store = AidenNotificationPreferencesStore(dir)
            store.awaitLoaded()
            assertEquals(AidenNotificationPreferences(), store.preferences.value)
            store.close()
        }
    }

    @Test
    fun updateBeforeLoadCompletesIsNotLostAndFlushWaitsForDisk() = runTest {
        val dir = tempFolder.newFolder("preferences-early-update")
        val dispatcher = StandardTestDispatcher(testScheduler)
        val store = AidenNotificationPreferencesStore(dir, dispatcher)
        store.update { it.copy(finishedRunsEnabled = false) }
        store.awaitLoaded()
        assertFalse(store.preferences.value.finishedRunsEnabled)
        store.flush()
        store.close()

        val reloaded = AidenNotificationPreferencesStore(dir, dispatcher)
        reloaded.awaitLoaded()
        assertFalse(reloaded.preferences.value.finishedRunsEnabled)
        assertTrue(reloaded.preferences.value.hideSensitiveOnLockScreen)
        reloaded.close()
    }

    @Test
    fun closeIsIdempotentAndStopsFurtherUpdates() {
        val dir = tempFolder.newFolder("preferences-close")
        runBlocking {
            val store = AidenNotificationPreferencesStore(dir)
            store.awaitLoaded()
            store.update { it.copy(liveUpdatesEnabled = false) }
            store.flush()
            store.flush()
            store.close()
            store.close()
            val afterClose = store.update { it.copy(liveUpdatesEnabled = true) }
            assertFalse(afterClose.liveUpdatesEnabled)
        }
    }

    // --- Lock-screen redaction ---

    @Test
    fun redactedPublicSummaryNeverLeaksChatTitlesPromptsToolsOrPaths() {
        val sensitiveTitle = "Payroll reconciliation for /Users/alice/Secret"
        val sensitiveActivity = "Using tool: read_file /Users/alice/.ssh/id_rsa"
        val sensitiveExcerpt = "prompt: summarize the confidential merger memo"
        val sensitiveValues = listOf(
            sensitiveTitle,
            sensitiveActivity,
            sensitiveExcerpt,
            "read_file",
            "/Users/alice",
            "Payroll",
            "merger"
        )

        for (status in AgentRunActivityStatus.entries) {
            val summary = aidenRedactedPublicSummary(
                status = status,
                sessionTitle = sensitiveTitle,
                currentActivity = sensitiveActivity,
                responseExcerpt = sensitiveExcerpt,
                resolve = redactionResolver()
            )
            assertEquals("Aiden", summary.title)
            for (sensitive in sensitiveValues) {
                assertFalse(summary.title.contains(sensitive))
                assertFalse(summary.text.contains(sensitive))
            }
        }
    }

    @Test
    fun redactedPublicSummaryUsesOnlyGenericStatusCopy() {
        val summaryFor = { status: AgentRunActivityStatus ->
            aidenRedactedPublicSummary(
                status = status,
                sessionTitle = "Secret",
                currentActivity = "Secret tool",
                responseExcerpt = "Secret text",
                resolve = redactionResolver()
            ).text
        }

        assertEquals("Run in progress", summaryFor(AgentRunActivityStatus.THINKING))
        assertEquals("Run in progress", summaryFor(AgentRunActivityStatus.USING_TOOL))
        assertEquals("Needs your attention", summaryFor(AgentRunActivityStatus.WAITING_FOR_APPROVAL))
        assertEquals("Needs your attention", summaryFor(AgentRunActivityStatus.WAITING_FOR_ANSWER))
        assertEquals("Run finished", summaryFor(AgentRunActivityStatus.COMPLETE))
        assertEquals("Run finished", summaryFor(AgentRunActivityStatus.FAILED))
        assertEquals("Run finished", summaryFor(AgentRunActivityStatus.CANCELLED))
    }

    // --- Notification action parsing and dispatch ---

    @Test
    fun parserAcceptsApproveDenyAndQuickReply() {
        assertEquals(
            AidenNotificationAction.Approve("inst-1", "chat-1", "run-1", "approval-1"),
            AidenNotificationActionParser.parse(
                action = AidenNotificationActionContract.ACTION_APPROVE,
                instanceId = "inst-1",
                chatId = "chat-1",
                runId = "run-1",
                approvalId = "approval-1"
            )
        )
        assertEquals(
            AidenNotificationAction.Deny("inst-1", "chat-1", "run-1", "approval-1"),
            AidenNotificationActionParser.parse(
                action = AidenNotificationActionContract.ACTION_DENY,
                instanceId = "inst-1",
                chatId = "chat-1",
                runId = "run-1",
                approvalId = "approval-1"
            )
        )
        assertEquals(
            AidenNotificationAction.Reply("inst-1", "chat-1", "run-1", "prompt-1", "Yes, proceed"),
            AidenNotificationActionParser.parse(
                action = AidenNotificationActionContract.ACTION_REPLY,
                instanceId = "inst-1",
                chatId = "chat-1",
                runId = "run-1",
                promptId = "prompt-1",
                replyText = "  Yes, proceed  "
            )
        )
    }

    @Test
    fun parserRejectsUnknownActionsMissingIdsAndUnsafeIdentifiers() {
        assertNull(AidenNotificationActionParser.parse(null, "inst", "chat", "run"))
        assertNull(AidenNotificationActionParser.parse("other.ACTION", "inst", "chat", "run"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_APPROVE, null, "chat", "run", approvalId = "approval"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_APPROVE, "inst", "", "run", approvalId = "approval"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_APPROVE, "inst", "chat", "run", approvalId = null))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_APPROVE, "inst", "chat", "run", approvalId = "bad id"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_DENY, "inst/..", "chat", "run", approvalId = "approval"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_REPLY, "inst", "chat", "run", promptId = null, replyText = "hello"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_REPLY, "inst", "chat", "run", promptId = "bad\u0000id", replyText = "hello"))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_REPLY, "inst", "chat", "run", promptId = "prompt", replyText = null))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_REPLY, "inst", "chat", "run", promptId = "prompt", replyText = "   \n\t "))
        assertNull(AidenNotificationActionParser.parse(AidenNotificationActionContract.ACTION_REPLY, "inst", "chat", "run", promptId = "prompt", replyText = "x".repeat(AidenNotificationActionParser.MAX_REPLY_CHARS + 1)))
    }

    @Test
    fun parserAcceptsAReplyAtThe4000CharacterLimit() {
        val longest = "a".repeat(AidenNotificationActionParser.MAX_REPLY_CHARS)
        val parsed = AidenNotificationActionParser.parse(
            action = AidenNotificationActionContract.ACTION_REPLY,
            instanceId = "inst",
            chatId = "chat",
            runId = "run",
            promptId = "prompt",
            replyText = longest
        )
        assertEquals(AidenNotificationAction.Reply("inst", "chat", "run", "prompt", longest), parsed)
    }

    @Test
    fun dispatcherRoutesApproveDenyAndReplyToTheRegisteredHandler() {
        val dispatcher = AidenNotificationActionDispatcher()
        val received = mutableListOf<AidenNotificationAction>()
        val approve = AidenNotificationAction.Approve("inst", "chat", "run", "approval")
        assertFalse(dispatcher.dispatch(approve))
        assertFalse(dispatcher.hasHandler())

        dispatcher.registerHandler { received += it }
        assertTrue(dispatcher.hasHandler())
        val actions = listOf(
            approve,
            AidenNotificationAction.Deny("inst", "chat", "run", "approval"),
            AidenNotificationAction.Reply("inst", "chat", "run", "prompt", "hello")
        )
        for (action in actions) {
            assertTrue(dispatcher.dispatch(action))
        }
        assertEquals(actions, received)

        dispatcher.setHandler(null)
        assertFalse(dispatcher.hasHandler())
        assertFalse(dispatcher.dispatch(approve))
    }

    @Test
    fun dispatcherSurvivesAFailingHandlerAndAcceptsConcurrentDispatch() {
        val dispatcher = AidenNotificationActionDispatcher()
        val approve = AidenNotificationAction.Approve("inst", "chat", "run", "approval")
        dispatcher.setHandler { throw IllegalStateException("boom") }
        assertFalse(dispatcher.dispatch(approve))

        val received = Collections.synchronizedList(mutableListOf<AidenNotificationAction>())
        dispatcher.setHandler { received += it }
        val executor = Executors.newFixedThreadPool(4)
        try {
            val done = CountDownLatch(4)
            repeat(4) { worker ->
                executor.execute {
                    repeat(50) { index ->
                        dispatcher.dispatch(
                            AidenNotificationAction.Approve(
                                instanceId = "inst",
                                chatId = "chat-$worker",
                                runId = "run-$worker",
                                approvalId = "approval-$index"
                            )
                        )
                    }
                    done.countDown()
                }
            }
            assertTrue(done.await(10, TimeUnit.SECONDS))
        } finally {
            executor.shutdownNow()
        }
        assertEquals(200, received.size)
        assertEquals(200, received.toSet().size)
    }

    @Test
    fun dispatchSuspendAwaitsAsyncCompletionAndPropagatesEveryResult() = runBlocking {
        val dispatcher = AidenNotificationActionDispatcher()
        val approve = AidenNotificationAction.Approve("inst", "chat", "run", "approval")
        assertEquals(AidenNotificationActionResult.REJECTED, dispatcher.dispatchSuspend(approve))

        val completed = AtomicBoolean(false)
        dispatcher.registerSuspendHandler {
            delay(25)
            completed.set(true)
            AidenNotificationActionResult.DISPATCHED
        }
        assertEquals(AidenNotificationActionResult.DISPATCHED, dispatcher.dispatchSuspend(approve))
        assertTrue(completed.get())

        dispatcher.registerSuspendHandler { AidenNotificationActionResult.REJECTED }
        assertEquals(AidenNotificationActionResult.REJECTED, dispatcher.dispatchSuspend(approve))

        dispatcher.registerSuspendHandler { throw IllegalStateException("network down") }
        assertEquals(AidenNotificationActionResult.FAILED, dispatcher.dispatchSuspend(approve))

        dispatcher.registerSuspendHandler {
            delay(25)
            AidenNotificationActionResult.FAILED
        }
        assertEquals(AidenNotificationActionResult.FAILED, dispatcher.dispatchSuspend(approve))
    }

    @Test
    fun dispatcherKeepsLegacySyncHandlersWorkingThroughBothEntryPoints() = runBlocking {
        val dispatcher = AidenNotificationActionDispatcher()
        val approve = AidenNotificationAction.Approve("inst", "chat", "run", "approval")
        dispatcher.registerHandler { }
        assertEquals(AidenNotificationActionResult.DISPATCHED, dispatcher.dispatchSuspend(approve))
        assertTrue(dispatcher.dispatch(approve))

        dispatcher.setHandler { throw IllegalStateException("boom") }
        assertEquals(AidenNotificationActionResult.FAILED, dispatcher.dispatchSuspend(approve))
        assertFalse(dispatcher.dispatch(approve))

        dispatcher.registerSuspendHandler { AidenNotificationActionResult.DISPATCHED }
        assertTrue(dispatcher.hasHandler())
        dispatcher.setHandler(null)
        assertFalse(dispatcher.hasHandler())
        assertEquals(AidenNotificationActionResult.REJECTED, dispatcher.dispatchSuspend(approve))
    }

    // --- Scheduled and Bot routine notification policy ---

    @Test
    fun scheduledNotifierSuppressesBotRoutinesWhenTheCategoryIsOff() {
        assertTrue(AidenScheduledRunNotifier.botRoutineNotificationsAllowed(AidenNotificationPreferences()))
        assertFalse(
            AidenScheduledRunNotifier.botRoutineNotificationsAllowed(
                AidenNotificationPreferences(botRoutinesEnabled = false)
            )
        )
    }

    @Test
    fun scheduledNotifierRedactsLockScreenContentWhenHideSensitiveIsOn() {
        val sensitiveTitle = "Payroll bot"
        val sensitiveBody = "Quarterly routine: summarize /Users/alice/secret merger memo"
        val sensitiveValues = listOf(
            sensitiveTitle,
            sensitiveBody,
            "Payroll",
            "Quarterly routine",
            "/Users/alice",
            "merger"
        )
        val hidden = AidenScheduledRunNotifier.lockScreenNotificationSummary(
            preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = true),
            title = sensitiveTitle,
            body = sensitiveBody,
            status = AgentRunActivityStatus.COMPLETE,
            resolve = redactionResolver()
        )
        assertEquals("Aiden", hidden.title)
        assertEquals("Run finished", hidden.text)
        for (sensitive in sensitiveValues) {
            assertFalse(hidden.title.contains(sensitive))
            assertFalse(hidden.text.contains(sensitive))
        }

        val handoff = AidenScheduledRunNotifier.lockScreenNotificationSummary(
            preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = true),
            title = sensitiveTitle,
            body = sensitiveBody,
            status = AgentRunActivityStatus.WAITING_FOR_ANSWER,
            resolve = redactionResolver()
        )
        assertEquals("Aiden", handoff.title)
        assertEquals("Needs your attention", handoff.text)
        for (sensitive in sensitiveValues) {
            assertFalse(handoff.title.contains(sensitive))
            assertFalse(handoff.text.contains(sensitive))
        }

        val visible = AidenScheduledRunNotifier.lockScreenNotificationSummary(
            preferences = AidenNotificationPreferences(hideSensitiveOnLockScreen = false),
            title = sensitiveTitle,
            body = sensitiveBody,
            status = AgentRunActivityStatus.COMPLETE,
            resolve = redactionResolver()
        )
        assertEquals(sensitiveTitle, visible.title)
        assertEquals(sensitiveBody, visible.text)
    }

    // --- Foreground run service ---

    private class RecordingServiceContext : ContextWrapper(null) {
        val started = mutableListOf<Intent>()
        val stopped = mutableListOf<Intent>()

        override fun startService(service: Intent): ComponentName? {
            started += service
            return null
        }

        override fun stopService(service: Intent): Boolean {
            stopped += service
            return true
        }
    }

    @Test
    fun activeRunServiceOverridesTheForegroundServiceTimeoutCallback() {
        val method = AidenActiveRunService::class.java.getDeclaredMethod(
            "onTimeout",
            Int::class.javaPrimitiveType,
            Int::class.javaPrimitiveType
        )
        assertEquals(Void.TYPE, method.returnType)
        assertEquals(AidenActiveRunService::class.java, method.declaringClass)
    }

    @Test
    fun activeRunServiceStopStopsTheServiceWithoutStartingIt() {
        AidenActiveRunService.coordinator.resetForTest()
        val context = RecordingServiceContext()
        AidenActiveRunService.stop(context)
        assertEquals(1, context.stopped.size)
        assertTrue(context.started.isEmpty())
    }

    @Test
    fun activeRunServiceDefersStopUntilPendingForegroundStartFulfillsContract() {
        val coordinator = AidenActiveRunServiceCoordinator()
        // Idle stop calls stopService directly.
        assertTrue(coordinator.requestStop())

        // Rapid start -> stop before onStartCommand runs must defer stopService.
        coordinator.beginStart()
        assertTrue(coordinator.hasPendingForegroundStart())
        assertFalse(coordinator.requestStop())
        // Once onStartCommand calls startForeground(), it sees the deferred stop and stops immediately.
        assertTrue(coordinator.onStartCommandHandled(isStopIntent = false))
        assertFalse(coordinator.hasPendingForegroundStart())

        // After startForeground() already ran, stop() calls stopService directly.
        coordinator.beginStart()
        assertFalse(coordinator.onStartCommandHandled(isStopIntent = false))
        assertTrue(coordinator.requestStop())

        // A second start before onStartCommand cancels the deferred stop.
        coordinator.beginStart()
        assertFalse(coordinator.requestStop())
        coordinator.beginStart()
        assertFalse(coordinator.onStartCommandHandled(isStopIntent = false))
        assertFalse(coordinator.onStartCommandHandled(isStopIntent = false))

        // Two starts followed by stop only stops once the final pending start is fulfilled.
        coordinator.beginStart()
        coordinator.beginStart()
        assertFalse(coordinator.requestStop())
        assertFalse(coordinator.onStartCommandHandled(isStopIntent = false))
        assertTrue(coordinator.onStartCommandHandled(isStopIntent = false))

        // Failed startForegroundService rolls back pendingStartCount so stop works normally.
        coordinator.beginStart()
        coordinator.onStartFailed()
        assertFalse(coordinator.hasPendingForegroundStart())
        assertTrue(coordinator.requestStop())
    }

    @Test
    fun authenticatedNotificationActionsRequireAndroid12AndRejectLockedDeviceBroadcasts() {
        for (sdk in 26..30) {
            assertFalse(
                "API $sdk does not enforce setAuthenticationRequired(true)",
                AidenRemoteLiveNotificationManager.supportsAuthenticatedNotificationActions(sdk)
            )
        }
        for (sdk in 31..36) {
            assertTrue(
                "API $sdk enforces setAuthenticationRequired(true)",
                AidenRemoteLiveNotificationManager.supportsAuthenticatedNotificationActions(sdk)
            )
        }

        val dispatched = AtomicBoolean(false)
        AidenNotificationActionDispatcher.shared.setHandler { dispatched.set(true) }
        try {
            val receiver = AidenNotificationActionReceiver { true }
            receiver.onReceive(RecordingServiceContext(), Intent())
            assertFalse(dispatched.get())
        } finally {
            AidenNotificationActionDispatcher.shared.setHandler(null)
        }
    }

    @Test
    fun quickReplyQuestionIdIsSuppliedOnlyForSingleQuestionPhoneStreams() {
        val q1 = AidenRemoteQuestion(
            question = "Deploy now?",
            header = "Deploy",
            options = emptyList(),
            multiSelect = false
        )
        val q2 = AidenRemoteQuestion(
            question = "Which region?",
            header = "Region",
            options = emptyList(),
            multiSelect = false
        )
        val single = AidenPendingQuestion(
            id = "prompt-single",
            questions = listOf(q1),
            expiresAt = Instant.parse("2030-01-01T00:00:00Z"),
            canRespond = true
        )
        val multi = single.copy(id = "prompt-multi", questions = listOf(q1, q2))
        val empty = single.copy(id = "prompt-empty", questions = emptyList())

        assertEquals("prompt-single", aidenSingleQuestionQuickReplyId("stream-1", single))
        assertNull(aidenSingleQuestionQuickReplyId("stream-1", multi))
        assertNull(aidenSingleQuestionQuickReplyId("stream-1", empty))
        assertNull(aidenSingleQuestionQuickReplyId(null, single))
        assertNull(aidenSingleQuestionQuickReplyId("stream-1", null))
    }

    // --- LiveUpdate progress and critical text ---

    @Test
    fun liveUpdateProgressAdvancesWithRunStatus() {
        assertEquals(10, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.STARTING))
        assertEquals(25, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.THINKING))
        assertEquals(40, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.SEARCHING_FILES))
        assertEquals(45, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.READING_FILES))
        assertEquals(55, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.USING_TOOL))
        assertEquals(65, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.RUNNING_COMMAND))
        assertEquals(80, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.RESPONDING))
        assertEquals(90, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.WAITING_FOR_APPROVAL))
        assertEquals(90, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.WAITING_FOR_ANSWER))
        assertEquals(100, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.COMPLETE))
        assertEquals(100, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.FAILED))
        assertEquals(100, AidenLiveUpdate.progressPercent(AgentRunActivityStatus.CANCELLED))

        assertTrue(AidenLiveUpdate.progressPercent(AgentRunActivityStatus.STARTING) < AidenLiveUpdate.progressPercent(AgentRunActivityStatus.THINKING))
        assertTrue(AidenLiveUpdate.progressPercent(AgentRunActivityStatus.THINKING) < AidenLiveUpdate.progressPercent(AgentRunActivityStatus.RESPONDING))
        assertTrue(AidenLiveUpdate.progressPercent(AgentRunActivityStatus.RESPONDING) <= AidenLiveUpdate.progressPercent(AgentRunActivityStatus.COMPLETE))
        for (status in AgentRunActivityStatus.entries) {
            assertTrue(AidenLiveUpdate.progressPercent(status) in 0..AidenLiveUpdate.MAX_PROGRESS)
        }
    }

    @Test
    fun liveUpdateShortCriticalTextIsGenericAndStatusSpecific() {
        assertEquals("Running", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.THINKING, liveResolver()))
        assertEquals("Running", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.USING_TOOL, liveResolver()))
        assertEquals("Needs you", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.WAITING_FOR_APPROVAL, liveResolver()))
        assertEquals("Needs you", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.WAITING_FOR_ANSWER, liveResolver()))
        assertEquals("Done", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.COMPLETE, liveResolver()))
        assertEquals("Failed", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.FAILED, liveResolver()))
        assertEquals("Stopped", AidenLiveUpdate.shortCriticalText(AgentRunActivityStatus.CANCELLED, liveResolver()))
        assertEquals(AidenLiveUpdateCritical.NEEDS_ATTENTION, AidenLiveUpdate.critical(AgentRunActivityStatus.WAITING_FOR_ANSWER))
    }

    @Test
    fun liveUpdateProgressCarriesClampedPercentAndShortCriticalText() {
        val running = AidenLiveUpdate.progress(AgentRunActivityStatus.RESPONDING, liveResolver())
        assertEquals(80, running.percent)
        assertEquals(100, running.max)
        assertFalse(running.indeterminate)
        assertEquals("Running", running.shortCriticalText)

        val waiting = AidenLiveUpdate.progress(AgentRunActivityStatus.WAITING_FOR_APPROVAL, liveResolver())
        assertEquals(90, waiting.percent)
        assertEquals("Needs you", waiting.shortCriticalText)

        assertEquals(100, AidenLiveUpdate.progress(AgentRunActivityStatus.THINKING, 250, liveResolver()).percent)
        assertEquals(0, AidenLiveUpdate.progress(AgentRunActivityStatus.THINKING, -25, liveResolver()).percent)
    }
}
