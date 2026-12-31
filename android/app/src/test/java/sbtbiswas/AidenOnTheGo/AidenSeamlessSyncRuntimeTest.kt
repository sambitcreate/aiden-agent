package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionController
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionResumeTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotSessionTransport
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotStreamGone
import sbtbiswas.AidenOnTheGo.features.remote.AidenInboxEventsSource
import sbtbiswas.AidenOnTheGo.features.remote.AidenInboxHintController
import sbtbiswas.AidenOnTheGo.features.remote.AidenInboxPollPolicy
import sbtbiswas.AidenOnTheGo.features.remote.AidenInboxPollRole
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptKey
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptLoader
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSettlement
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSnapshot
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSource
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxQuestionReply
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenBotSession
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionEvent
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionEventPayload
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionSendResponse
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionStateView
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineProposalDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineProposalRespondResult
import sbtbiswas.AidenOnTheGo.models.AidenBotQuestionAnswerReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotConnectionRequestReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanRespondReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotPlanRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessAnswerRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessAnswerReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotHandoffAnswerRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotHandoffAnswerReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotHandoffOpenOnMacReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotIssueActRequest
import sbtbiswas.AidenOnTheGo.models.AidenBotIssueActReceipt
import sbtbiswas.AidenOnTheGo.models.AidenBotSettingsChangeDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotSettingsChangeRespondResult
import sbtbiswas.AidenOnTheGo.models.AidenBotSkillProposalDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotSkillProposalRespondResult
import sbtbiswas.AidenOnTheGo.models.AidenBotLessonDecision
import sbtbiswas.AidenOnTheGo.models.AidenBotLessonRespondResult
import sbtbiswas.AidenOnTheGo.models.AidenBotLearningUndoResult
import sbtbiswas.AidenOnTheGo.models.AidenQuestionRespondRequest
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestion
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestionOption
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.models.AidenStreamInputMode
import sbtbiswas.AidenOnTheGo.models.AidenApprovalResponse
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintDomain
import sbtbiswas.AidenOnTheGo.protocol.AidenInboxHintEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.IOException
import java.time.Instant
import java.util.UUID

@OptIn(ExperimentalCoroutinesApi::class)
class AidenSeamlessSyncRuntimeTest {
    private val promptCopy = AidenInboxPromptCopy(
        questionFallback = "Aiden has a question",
        reviewOnly = "This paired device can review approvals but cannot respond.",
        scheduleWriteRequired = "Schedule write access is required to approve this task.",
        taskOnComputer = "This task must be approved on your paired computer.",
        allowOnComputer = "Allow this on your computer. You can deny it here.",
        cancel = "Cancel",
        deny = "Deny",
        approveTask = "Approve task",
        allowOnce = "Allow once",
        thisChat = "This chat",
        always = "Always",
        denied = "Denied",
        allowedOnce = "Allowed once",
        allowedInThisChat = "Allowed in this chat",
        alwaysAllowedInThisWorkspace = "Always allowed in this workspace",
        answeredReplyFormat = "Answered: %1\$s",
        answerFailed = "Your answer wasn’t sent. Try again.",
        replyFailed = "Your reply wasn’t sent. Try again."
    )

    // --- Inbox poll policy + hint controller ---

    @Test
    fun inboxPollPolicyMatchesIOSIntervalsJitterBackoffAndHeartbeat() {
        assertEquals(15_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 0, 0.0))
        assertEquals(30_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.BACKGROUND, 0, 0.0))
        assertEquals(60_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.INBOX_HIDDEN, 0, 0.0))
        assertEquals(15_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, -1, 0.0))
        assertEquals(30_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 1, 0.0))
        assertEquals(60_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 2, 0.0))
        assertEquals(120_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 3, 0.0))
        assertEquals(300_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 4, 0.0))

        // Jitter stretches by 1 + clamp(jitter, 0...0.2).
        assertEquals(18_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 0, 5.0))
        assertEquals(15_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 0, -1.0))
        assertEquals(16_500L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.FOCUSED, 0, 0.1))
        assertEquals(36_000L, AidenInboxPollPolicy.delayMillis(AidenInboxPollRole.BACKGROUND, 0, 5.0))

        assertEquals(120_000L, AidenInboxPollPolicy.hintSafetyHeartbeatMillis(0.0))
        assertEquals(144_000L, AidenInboxPollPolicy.hintSafetyHeartbeatMillis(0.2))
        assertEquals(144_000L, AidenInboxPollPolicy.hintSafetyHeartbeatMillis(5.0))
        assertEquals(
            listOf(1_000L, 2_000L, 4_000L, 8_000L, 16_000L, 30_000L, 30_000L),
            (1..7).map { AidenInboxPollPolicy.hintBackoffMillis(it) }
        )

        assertEquals(AidenInboxPollRole.INBOX_HIDDEN, AidenInboxPollPolicy.role(false, true, 1))
        assertEquals(AidenInboxPollRole.FOCUSED, AidenInboxPollPolicy.role(true, true, 3))
        assertEquals(AidenInboxPollRole.FOCUSED, AidenInboxPollPolicy.role(true, false, 1))
        assertEquals(AidenInboxPollRole.BACKGROUND, AidenInboxPollPolicy.role(true, false, 2))
        assertEquals(
            setOf(
                AidenInboxHintDomain.CHATS,
                AidenInboxHintDomain.BOTS,
                AidenInboxHintDomain.WORKSPACES,
                AidenInboxHintDomain.RUNS
            ),
            AidenInboxPollPolicy.INBOX_RELEVANT_DOMAINS
        )
    }

    @Test
    fun inboxHintControllerConnectsOnReadyAndCoalescesHintDomains() = runTest {
        val shared = MutableSharedFlow<AidenInboxHintEvent>(extraBufferCapacity = 16)
        val opened = mutableListOf<String>()
        val source = AidenInboxEventsSource { id ->
            opened += id
            shared
        }
        val callbackBatches = mutableListOf<Set<AidenInboxHintDomain>>()
        val flowBatches = mutableListOf<Set<AidenInboxHintDomain>>()
        var readyCount = 0
        val controller = AidenInboxHintController(
            scope = backgroundScope,
            source = source,
            jitter = { 0.0 },
            coalesceMillis = 100L,
            onInvalidated = { callbackBatches += it },
            onReady = { readyCount += 1 }
        )
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
            controller.invalidations.collect { flowBatches += it }
        }
        controller.start("mac-a")
        runCurrent()
        assertEquals(listOf("mac-a"), opened)
        assertFalse(controller.isHintStreamConnected.value)
        assertEquals(15_000L, controller.pollDelayMillis(AidenInboxPollRole.FOCUSED))
        assertEquals("mac-a", controller.activeInstanceId.value)

        shared.tryEmit(AidenInboxHintEvent.Ready)
        runCurrent()
        assertTrue(controller.isHintStreamConnected.value)
        assertEquals(0, controller.hintStreamFailures.value)
        assertEquals(1, readyCount)
        assertEquals(120_000L, controller.pollDelayMillis(AidenInboxPollRole.FOCUSED))

        shared.tryEmit(AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.CHATS)))
        shared.tryEmit(AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.BOTS, AidenInboxHintDomain.CHATS)))
        shared.tryEmit(AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.MODELS, AidenInboxHintDomain.ROUTINE_FEED)))
        runCurrent()
        assertTrue("hints wait for the coalesce window", callbackBatches.isEmpty())
        advanceTimeBy(101L)
        runCurrent()
        val expected = setOf(AidenInboxHintDomain.CHATS, AidenInboxHintDomain.BOTS, AidenInboxHintDomain.MODELS, AidenInboxHintDomain.ROUTINE_FEED)
        assertEquals(listOf(expected), callbackBatches)
        assertEquals(listOf(expected), flowBatches)

        controller.stop()
        runCurrent()
        assertFalse(controller.isHintStreamConnected.value)
        assertNull(controller.activeInstanceId.value)
    }

    @Test
    fun inboxHintControllerBacksOffExponentiallyAndPausesCleanly() = runTest {
        var attempts = 0
        val source = AidenInboxEventsSource {
            attempts += 1
            flow {
                if (attempts < 3) throw IOException("hint stream down")
                emit(AidenInboxHintEvent.Ready)
                awaitCancellation()
            }
        }
        val controller = AidenInboxHintController(
            scope = backgroundScope,
            source = source,
            jitter = { 0.0 },
            coalesceMillis = 50L
        )
        controller.start("mac-a")
        runCurrent()
        assertEquals(1, attempts)
        assertFalse(controller.isHintStreamConnected.value)
        assertEquals(1, controller.hintStreamFailures.value)

        advanceTimeBy(999L)
        runCurrent()
        assertEquals("first backoff is 1 s", 1, attempts)
        advanceTimeBy(1L)
        runCurrent()
        assertEquals(2, attempts)
        assertEquals(2, controller.hintStreamFailures.value)

        advanceTimeBy(1_999L)
        runCurrent()
        assertEquals("second backoff is 2 s", 2, attempts)
        advanceTimeBy(1L)
        runCurrent()
        assertEquals(3, attempts)
        assertTrue(controller.isHintStreamConnected.value)
        assertEquals(0, controller.hintStreamFailures.value)

        controller.pause()
        runCurrent()
        assertFalse(controller.isHintStreamConnected.value)
        assertFalse(controller.isForeground.value)
        advanceTimeBy(60_000L)
        runCurrent()
        assertEquals("paused streams do not reconnect", 3, attempts)
        assertEquals(15_000L, controller.pollDelayMillis(AidenInboxPollRole.FOCUSED))

        controller.resume()
        runCurrent()
        assertEquals(4, attempts)
        assertTrue(controller.isHintStreamConnected.value)
        assertTrue(controller.isForeground.value)

        controller.stop()
        controller.stop()
        runCurrent()
        assertFalse(controller.isHintStreamConnected.value)
        assertNull(controller.activeInstanceId.value)
    }

    @Test
    fun inboxHintControllerPausesResumesSwitchesHostsAndRefusesPermanently() = runTest {
        val opened = mutableListOf<String>()
        val cancelled = mutableListOf<String>()
        val channels = mutableMapOf<String, Channel<AidenInboxHintEvent>>()
        val source = AidenInboxEventsSource { id ->
            opened += id
            val channel = channels.getOrPut(id) { Channel(Channel.UNLIMITED) }
            flow {
                try {
                    for (event in channel) emit(event)
                } finally {
                    cancelled += id
                }
            }
        }
        val controller = AidenInboxHintController(
            scope = backgroundScope,
            source = source,
            jitter = { 0.0 },
            coalesceMillis = 50L
        )
        controller.start("mac-a")
        runCurrent()
        channels.getValue("mac-a").trySend(AidenInboxHintEvent.Ready)
        runCurrent()
        assertTrue(controller.isHintStreamConnected.value)

        controller.pause()
        runCurrent()
        assertEquals(listOf("mac-a"), cancelled)
        assertFalse(controller.isHintStreamConnected.value)
        controller.resume()
        runCurrent()
        assertEquals(listOf("mac-a", "mac-a"), opened)
        assertFalse(controller.isHintStreamConnected.value)
        channels.getValue("mac-a").trySend(AidenInboxHintEvent.Ready)
        runCurrent()
        assertTrue(controller.isHintStreamConnected.value)

        controller.switchHost("mac-b")
        runCurrent()
        assertEquals("mac-b", controller.activeInstanceId.value)
        assertEquals(listOf("mac-a", "mac-a", "mac-b"), opened)
        assertEquals(2, cancelled.size)
        assertFalse(controller.isHintStreamConnected.value)
        channels.getValue("mac-b").trySend(AidenInboxHintEvent.Ready)
        runCurrent()
        assertTrue(controller.isHintStreamConnected.value)

        controller.stop()
        runCurrent()
        assertFalse(controller.isHintStreamConnected.value)
        assertNull(controller.activeInstanceId.value)
        advanceTimeBy(10_000L)
        runCurrent()
        assertEquals(3, opened.size)

        // 403/404 refuses the stream until a host/grant change starts it again.
        var refusalOpens = 0
        val refusalSource = AidenInboxEventsSource {
            refusalOpens += 1
            flow {
                throw AidenRemoteClientException.Server(
                    404,
                    AidenRemoteErrorEnvelope.Body(AidenRemoteErrorCode.NOT_FOUND, "Not wired.", "req_1", false)
                )
            }
        }
        val refused = AidenInboxHintController(
            scope = backgroundScope,
            source = refusalSource,
            jitter = { 0.0 },
            coalesceMillis = 50L
        )
        refused.start("mac-a")
        runCurrent()
        assertTrue(refused.isHintStreamRefused.value)
        assertEquals(1, refusalOpens)
        advanceTimeBy(120_000L)
        runCurrent()
        assertEquals(1, refusalOpens)
        refused.stop()
        assertFalse(refused.isHintStreamRefused.value)
        refused.start("mac-a")
        runCurrent()
        assertTrue(refused.isHintStreamRefused.value)
        assertEquals(2, refusalOpens)
        refused.unpair()
        runCurrent()
    }

    @Test
    fun inboxHintControllerDoesNotStrandHintsArrivingDuringEmissionAndCapturesGenerationEagerly() = runTest {
        val shared = MutableSharedFlow<AidenInboxHintEvent>(extraBufferCapacity = 16)
        val callbackBatches = mutableListOf<Set<AidenInboxHintDomain>>()
        var injectedDuringEmission = false
        val controller = AidenInboxHintController(
            scope = backgroundScope,
            source = AidenInboxEventsSource { _ -> shared },
            jitter = { 0.0 },
            coalesceMillis = 100L,
            onInvalidated = { batch ->
                callbackBatches += batch
                if (!injectedDuringEmission) {
                    injectedDuringEmission = true
                    shared.tryEmit(AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.BOTS)))
                }
            }
        )
        controller.start("mac-a")
        runCurrent()
        shared.tryEmit(AidenInboxHintEvent.Ready)
        runCurrent()

        shared.tryEmit(AidenInboxHintEvent.Hint(listOf(AidenInboxHintDomain.CHATS)))
        advanceTimeBy(101L)
        runCurrent()
        assertEquals(listOf(setOf(AidenInboxHintDomain.CHATS)), callbackBatches)

        // The hint emitted synchronously during flush must have scheduled a fresh coalesce job
        // rather than being stranded waiting for another hint.
        advanceTimeBy(101L)
        runCurrent()
        assertEquals(
            listOf(setOf(AidenInboxHintDomain.CHATS), setOf(AidenInboxHintDomain.BOTS)),
            callbackBatches
        )
        controller.stop()
        runCurrent()

        // Capturing generation eagerly prevents a lazily-started superseded stream from opening
        // under a newer generation if stop/start runs before the coroutine dispatches.
        val opened = mutableListOf<String>()
        val switched = AidenInboxHintController(
            scope = backgroundScope,
            source = AidenInboxEventsSource { id ->
                opened += id
                emptyFlow()
            },
            jitter = { 0.0 },
            coalesceMillis = 50L
        )
        switched.start("mac-stale")
        switched.switchHost("mac-current")
        runCurrent()
        assertEquals(listOf("mac-current"), opened)
        switched.stop()
        runCurrent()
    }

    // --- Pending prompt loader ---

    @Test
    fun pendingPromptLoaderLoadsSnapshotsPerHostAndMapsApprovalsAndQuestions() = runTest {
        val machine = PromptMachine(promptCopy)
        val loader = AidenPendingPromptLoader(
            scope = backgroundScope,
            source = machine.source
        )
        val approvalKey = AidenPendingPromptKey("mac-a", "chat_fixture_01")
        val questionKey = AidenPendingPromptKey("mac-b", "chat_fixture_01")
        val approvalGate = machine.expectSnapshot()
        val questionGate = machine.expectSnapshot()

        loader.appear(approvalKey, "v1", asksApproval = true)
        loader.appear(questionKey, "v1", asksApproval = false)
        assertEquals(
            mapOf(
                approvalKey to AidenInboxPromptCardState.Loading(asksApproval = true),
                questionKey to AidenInboxPromptCardState.Loading(asksApproval = false)
            ),
            loader.entries.value
        )
        runCurrent()
        assertEquals(listOf(approvalKey, questionKey), machine.snapshotKeys)
        assertTrue(loader.canRead(approvalKey))
        assertTrue(loader.showsCard(approvalKey))

        approvalGate.complete(
            AidenCurrentRunPrompt(
                protocolVersion = 1,
                chatId = approvalKey.chatId,
                runId = "run_fixture_01",
                state = "needs_approval",
                approvals = listOf(runApproval(approvalId = "approval_fixture_01", summary = "Run tests")),
                questions = emptyList()
            )
        )
        questionGate.complete(
            AidenCurrentRunPrompt(
                protocolVersion = 1,
                chatId = questionKey.chatId,
                runId = "run_fixture_02",
                state = "needs_input",
                approvals = emptyList(),
                questions = listOf(runQuestion(promptId = "question_fixture_01", text = "Continue?"))
            )
        )
        runCurrent()

        val approval = loader.entry(approvalKey) as AidenInboxPromptCardState.Approval
        assertEquals("Run tests", approval.headline)
        assertEquals("Deny", approval.deny?.label)
        assertEquals("Allowed once", approval.inlineChoices.first { it.decision == AidenApprovalDecision.ALLOW }.answered)
        val question = loader.entry(questionKey) as AidenInboxPromptCardState.Question
        assertEquals("Continue?", question.headline)
        assertEquals(listOf("Yes", "No"), question.replies.map { it.answer })
        assertTrue(loader.answeredIDs.isEmpty())
        assertTrue(loader.answeredVersions.isEmpty())
    }

    @Test
    fun pendingPromptLoaderCapsConcurrentReadsAndQueuesWaitingCards() = runTest {
        val machine = PromptMachine(promptCopy)
        val loader = AidenPendingPromptLoader(scope = backgroundScope, source = machine.source)
        val keys = (1..5).map { AidenPendingPromptKey("mac-a", "chat-$it") }
        val gates = List(5) { machine.expectSnapshot() }

        keys.forEach { loader.appear(it, "v1", asksApproval = true) }
        runCurrent()
        assertEquals(AidenPendingPromptLoader.MAX_CONCURRENT_READS, machine.activeSnapshots)
        assertEquals(3, machine.snapshotKeys.size)
        assertTrue(keys.all { loader.entry(it) is AidenInboxPromptCardState.Loading })

        gates[0].complete(idlePrompt(keys[0].chatId))
        runCurrent()
        assertEquals(4, machine.snapshotKeys.size)
        assertEquals("cap holds while one finishes and another starts", 3, machine.maxActiveSnapshots)
        assertEquals(AidenInboxPromptCardState.Unavailable(asksApproval = true), loader.entry(keys[0]))
        assertFalse(loader.showsCard(keys[0]))

        gates.drop(1).forEachIndexed { index, gate -> gate.complete(idlePrompt(keys[index + 1].chatId)) }
        runCurrent()
        assertEquals(3, machine.maxActiveSnapshots)
        assertEquals(5, machine.snapshotKeys.size)
        loader.stopReading()
        runCurrent()
    }

    @Test
    fun pendingPromptLoaderCoalescesVersionsDeduplicatesAndCancelsDroppedChats() = runTest {
        val machine = PromptMachine(promptCopy)
        val loader = AidenPendingPromptLoader(scope = backgroundScope, source = machine.source)
        val key = AidenPendingPromptKey("mac-a", "chat-1")
        val gate1 = machine.expectSnapshot()

        loader.appear(key, "v1", asksApproval = true)
        loader.appear(key, "v1", asksApproval = true)
        runCurrent()
        assertEquals("duplicate appearances coalesce", 1, machine.snapshotKeys.size)

        gate1.complete(waitingPrompt(key.chatId, approvalId = "approval-1", summary = "Run tests"))
        runCurrent()
        assertEquals("Run tests", (loader.entry(key) as AidenInboxPromptCardState.Approval).headline)

        loader.appear(key, "v1", asksApproval = true)
        runCurrent()
        assertEquals("same version never reads again", 1, machine.snapshotKeys.size)

        // A newer version keeps the loaded card on screen while it re-reads.
        val gate2 = machine.expectSnapshot()
        loader.appear(key, "v2", asksApproval = true)
        runCurrent()
        assertEquals(2, machine.snapshotKeys.size)
        assertEquals("Run tests", (loader.entry(key) as AidenInboxPromptCardState.Approval).headline)
        gate2.complete(waitingPrompt(key.chatId, approvalId = "approval-2", summary = "Second"))
        runCurrent()
        assertEquals("Second", (loader.entry(key) as AidenInboxPromptCardState.Approval).headline)

        // A newer read cancels the older one; its late answer never lands.
        val gate3 = machine.expectSnapshot()
        loader.appear(key, "v3", asksApproval = true)
        runCurrent()
        val gate4 = machine.expectSnapshot()
        loader.appear(key, "v4", asksApproval = true)
        runCurrent()
        assertTrue(machine.cancelledSnapshots.contains(key))
        assertEquals("Second", (loader.entry(key) as AidenInboxPromptCardState.Approval).headline)
        gate4.complete(waitingPrompt(key.chatId, approvalId = "approval-4", summary = "Fourth"))
        runCurrent()
        assertEquals("Fourth", (loader.entry(key) as AidenInboxPromptCardState.Approval).headline)
        gate3.complete(waitingPrompt(key.chatId, approvalId = "approval-3", summary = "Late"))
        runCurrent()
        assertEquals("Fourth", (loader.entry(key) as AidenInboxPromptCardState.Approval).headline)

        // Dropped chats lose their card and stop their read.
        val dropped = AidenPendingPromptKey("mac-a", "chat-dropped")
        val droppedGate = machine.expectSnapshot()
        loader.appear(dropped, "v1", asksApproval = true)
        runCurrent()
        loader.disappear(dropped)
        runCurrent()
        assertNull(loader.entry(dropped))
        assertTrue(machine.cancelledSnapshots.contains(dropped))
        assertTrue(machine.maxActiveSnapshots <= AidenPendingPromptLoader.MAX_CONCURRENT_READS)

        // Retaining the list removes rows that left it.
        val removed = AidenPendingPromptKey("mac-a", "chat-removed")
        machine.expectSnapshot()
        loader.appear(removed, "v1", asksApproval = true)
        runCurrent()
        loader.retain(setOf(key))
        runCurrent()
        assertNull(loader.entry(removed))
        assertTrue(machine.cancelledSnapshots.contains(removed))
        loader.stopReading()
        runCurrent()
    }

    @Test
    fun pendingPromptLoaderFallsBackToSseOn413AndLegacyAndHandlesOfflineAndIdle() = runTest {
        // Revision <= 72 host: no snapshot route, falls back to run events.
        val legacy = PromptMachine(promptCopy, supportsSnapshot = false)
        val legacyLoader = AidenPendingPromptLoader(
            scope = backgroundScope,
            source = legacy.source,
            settleDelayMillis = 20L
        )
        val legacyKey = AidenPendingPromptKey("mac-legacy", "chat-legacy")
        legacy.eventFlows[legacyKey] = flow {
            emit(runEvent(runId = "run-legacy", kind = AidenRemoteRunEvent.Kind.ApprovalRequired(runApproval("approval-legacy", "Legacy"))))
            awaitCancellation()
        }
        legacyLoader.appear(legacyKey, "v1", asksApproval = true)
        runCurrent()
        assertEquals(0, legacy.snapshotKeys.size)
        assertEquals(listOf(legacyKey), legacy.eventKeys)
        advanceTimeBy(100L)
        runCurrent()
        assertEquals("Legacy", (legacyLoader.entry(legacyKey) as AidenInboxPromptCardState.Approval).headline)
        legacyLoader.stopReading()
        runCurrent()

        // HTTP 413 on the snapshot route: falls back to run events.
        val oversized = PromptMachine(promptCopy, payloadTooLarge = true)
        val oversizedLoader = AidenPendingPromptLoader(
            scope = backgroundScope,
            source = oversized.source,
            settleDelayMillis = 20L
        )
        val oversizedKey = AidenPendingPromptKey("mac-73", "chat-413")
        oversized.eventFlows[oversizedKey] = flow {
            emit(runEvent(runId = "run-413", kind = AidenRemoteRunEvent.Kind.ApprovalRequired(runApproval("approval-413", "Oversized"))))
            awaitCancellation()
        }
        oversizedLoader.appear(oversizedKey, "v1", asksApproval = true)
        runCurrent()
        assertEquals(listOf(oversizedKey), oversized.snapshotKeys)
        advanceTimeBy(100L)
        runCurrent()
        assertEquals(listOf(oversizedKey), oversized.eventKeys)
        assertEquals("Oversized", (oversizedLoader.entry(oversizedKey) as AidenInboxPromptCardState.Approval).headline)
        oversizedLoader.stopReading()
        runCurrent()

        // Offline / error / idle snapshots settle to Unavailable without showing a card.
        val machine = PromptMachine(promptCopy)
        val loader = AidenPendingPromptLoader(scope = backgroundScope, source = machine.source)
        val offlineKey = AidenPendingPromptKey("mac-offline", "chat-offline")
        machine.access = { key ->
            if (key == offlineKey) AidenInboxPromptAccess(canObserve = false) else AidenInboxPromptAccess()
        }
        loader.appear(offlineKey, "v1", asksApproval = true)
        runCurrent()
        assertNull(loader.entry(offlineKey))
        assertFalse(loader.canRead(offlineKey))
        assertFalse(loader.showsCard(offlineKey))
        assertEquals(0, machine.snapshotKeys.size)

        val failedKey = AidenPendingPromptKey("mac-a", "chat-failed")
        val failedGate = machine.expectSnapshot()
        loader.appear(failedKey, "v1", asksApproval = true)
        runCurrent()
        failedGate.completeExceptionally(IOException("offline"))
        runCurrent()
        assertEquals(AidenInboxPromptCardState.Unavailable(asksApproval = true), loader.entry(failedKey))
        assertFalse(loader.showsCard(failedKey))

        val idleKey = AidenPendingPromptKey("mac-a", "chat-idle")
        val idleGate = machine.expectSnapshot()
        loader.appear(idleKey, "v1", asksApproval = false)
        runCurrent()
        idleGate.complete(idlePrompt(idleKey.chatId))
        runCurrent()
        assertEquals(AidenInboxPromptCardState.Unavailable(asksApproval = false), loader.entry(idleKey))
        loader.stopReading()
        runCurrent()
    }

    @Test
    fun pendingPromptLoaderAnswersInPlaceAndRollsBackRefusedAnswers() = runTest {
        val machine = PromptMachine(promptCopy)
        val loader = AidenPendingPromptLoader(scope = backgroundScope, source = machine.source)
        val key = AidenPendingPromptKey("mac-a", "chat-answer")
        val gate = machine.expectSnapshot()
        loader.appear(key, "v1", asksApproval = true)
        runCurrent()
        gate.complete(waitingPrompt(key.chatId, approvalId = "approval-1", summary = "Run tests"))
        runCurrent()
        val loaded = loader.entry(key) as AidenInboxPromptCardState.Approval
        val choice = loaded.inlineChoices.first { it.decision == AidenApprovalDecision.ALLOW }
        assertEquals("Allowed once", choice.answered)

        machine.answerGate = CompletableDeferred()
        loader.answer(key, choice)
        runCurrent()
        assertEquals(AidenInboxPromptCardState.Answering("Allowed once", asksApproval = true), loader.entry(key))
        assertEquals(setOf(key), loader.answeredIDs)
        assertEquals(mapOf(key to "v1"), loader.answeredVersions)
        val calls = machine.approvalAnswers
        assertEquals(1, calls.size)
        assertEquals("run-1", calls.single().runId)
        assertEquals("approval-1", calls.single().approvalId)
        assertEquals(choice, calls.single().choice)

        machine.answerGate!!.complete(Unit)
        runCurrent()
        assertEquals(AidenInboxPromptCardState.Answered("Allowed once", asksApproval = true), loader.entry(key))
        assertEquals(listOf(key), machine.answeredKeys)
        assertEquals(
            listOf(key to AidenPendingPromptSettlement.Approval("approval-1", AidenApprovalDecision.ALLOW)),
            machine.settlements
        )

        // A refused answer puts the prompt back with why, and clears on retry.
        val secondKey = AidenPendingPromptKey("mac-a", "chat-answer-fail")
        val secondGate = machine.expectSnapshot()
        loader.appear(secondKey, "v1", asksApproval = true)
        runCurrent()
        secondGate.complete(waitingPrompt(secondKey.chatId, approvalId = "approval-2", summary = "Second"))
        runCurrent()
        val secondLoaded = loader.entry(secondKey) as AidenInboxPromptCardState.Approval
        val secondChoice = secondLoaded.inlineChoices.first { it.decision == AidenApprovalDecision.ALLOW }
        machine.failure = IOException("offline")
        loader.answer(secondKey, secondChoice)
        runCurrent()
        val restored = loader.entry(secondKey) as AidenInboxPromptCardState.Approval
        assertEquals("Second", restored.headline)
        assertEquals("Your answer wasn’t sent. Try again.", restored.failure)
        assertEquals("Your answer wasn’t sent. Try again.", loader.failure(secondKey))
        assertFalse(secondKey in loader.answeredIDs)
        loader.stopReading()
        runCurrent()
    }

    // --- Bot session Last-Event-ID ---

    @Test
    fun botSessionSendsLastEventIdOnTransientReconnect() = runTest {
        val session = botSession()
        val transport = BotSyncTransport(session)
        val continued = session.copy(seq = session.seq + 1, partial = "Working")
        transport.feeds += flow {
            emit(snapshotEvent(session))
            emit(AidenBotSessionEvent(session.botId, session.epoch, session.seq + 1, AidenBotSessionEventPayload.Partial("Working")))
            throw IOException("Wi-Fi dropped")
        }
        transport.feeds += flow {
            emit(snapshotEvent(continued))
            awaitCancellation()
        }
        val controller = AidenBotSessionController(
            botId = session.botId,
            transport = transport,
            scope = backgroundScope,
            reconnectDelayMillis = 100L
        )
        controller.start()
        runCurrent()
        assertEquals(listOf(null), transport.eventOpens)
        assertEquals(1, transport.sessionReads.size)

        advanceTimeBy(101L)
        runCurrent()
        assertEquals(2, transport.eventOpens.size)
        assertEquals("${session.epoch}:${session.seq + 1}", transport.eventOpens[1])
        controller.stopFollowing()
        runCurrent()
    }

    @Test
    fun remoteBotSessionTransportKeepsResumeTransportAndSendsLastEventId() = runTest {
        val server = MockWebServer()
        server.enqueue(
            MockResponse()
                .setResponseCode(200)
                .setHeader("Content-Type", "text/event-stream")
        )
        server.start()
        try {
            val client = AidenRemoteClient(
                endpoint = server.url("/").toString().trimEnd('/'),
                credential = "test-token",
                customOkHttpClient = OkHttpClient()
            )
            val transport: AidenBotSessionTransport = AidenRemoteBotSessionTransport(client)
            assertTrue(transport is AidenBotSessionResumeTransport)
            (transport as AidenBotSessionResumeTransport).events("bot_sync_01", "epoch_sync_01:6").toList()
            val request = server.takeRequest()
            assertEquals("GET", request.method)
            assertEquals("/bots/bot_sync_01/session/events", request.path)
            assertEquals("epoch_sync_01:6", request.getHeader("Last-Event-ID"))
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun botSessionResetsLastEventIdAndRefetchesOnStreamGone410AndDecodedCode() = runTest {
        for (failure in listOf(
            AidenRemoteClientException.Server(
                410,
                AidenRemoteErrorEnvelope.Body(AidenRemoteErrorCode.STREAM_GONE, "Gone.", "req_1", false)
            ),
            AidenRemoteClientException.Server(
                409,
                AidenRemoteErrorEnvelope.Body(AidenRemoteErrorCode.STREAM_GONE, "Gone.", "req_2", false)
            ),
            AidenRemoteClientException.UnexpectedStatus(410)
        )) {
            val session = botSession()
            val transport = BotSyncTransport(session)
            val refreshed = session.copy(epoch = "epoch_sync_02", seq = 1)
            transport.feeds += flow {
                emit(snapshotEvent(session))
                emit(AidenBotSessionEvent(session.botId, session.epoch, session.seq + 1, AidenBotSessionEventPayload.Partial("Working")))
                transport.currentSession = refreshed
                throw failure
            }
            transport.feeds += flow {
                emit(snapshotEvent(refreshed))
                awaitCancellation()
            }
            val controller = AidenBotSessionController(
                botId = session.botId,
                transport = transport,
                scope = backgroundScope,
                reconnectDelayMillis = 100L
            )
            controller.start()
            runCurrent()
            assertEquals("clean snapshot refetch after STREAM_GONE", 2, transport.sessionReads.size)
            assertEquals("the refetched snapshot replaced state", refreshed.epoch, controller.state.value.session?.epoch)
            advanceTimeBy(101L)
            runCurrent()
            assertEquals(2, transport.eventOpens.size)
            assertNull("cursor is reset after STREAM_GONE", transport.eventOpens[1])
            controller.stopFollowing()
            runCurrent()
        }
        assertTrue(aidenBotStreamGone(AidenRemoteClientException.UnexpectedStatus(410)))
        assertFalse(aidenBotStreamGone(IOException("offline")))
    }

    @Test
    fun botSessionResetsCursorOnReplayGapClosedFrameGrantChangeAndStop() = runTest {
        val session = botSession()
        val transport = BotSyncTransport(session)
        transport.feeds += flow {
            emit(snapshotEvent(session))
            // Skips seq + 1 in the same epoch: a replay gap triggers a clean refetch.
            emit(AidenBotSessionEvent(session.botId, session.epoch, session.seq + 2, AidenBotSessionEventPayload.Partial("Gap")))
            throw IOException("dropped after gap")
        }
        transport.feeds += flow {
            emit(snapshotEvent(session))
            awaitCancellation()
        }
        val controller = AidenBotSessionController(
            botId = session.botId,
            transport = transport,
            scope = backgroundScope,
            reconnectDelayMillis = 100L
        )
        controller.start()
        runCurrent()
        assertEquals(2, transport.sessionReads.size)
        advanceTimeBy(101L)
        runCurrent()
        assertEquals(2, transport.eventOpens.size)
        assertNull("replay gap drops the cursor", transport.eventOpens[1])

        // A grant change reopens the feed with no cursor until a fresh frame lands.
        controller.updateFeedGrants(setOf(AidenRemoteCapability.BOT_ACTIVITY))
        runCurrent()
        assertEquals(3, transport.eventOpens.size)
        assertNull("grant change suppresses the cursor", transport.eventOpens[2])

        // Closing the feed (a Closed frame) also drops the cursor.
        val closedTransport = BotSyncTransport(session)
        closedTransport.feeds += flow {
            emit(snapshotEvent(session))
            emit(AidenBotSessionEvent(session.botId, session.epoch, session.seq + 1, AidenBotSessionEventPayload.Closed))
        }
        closedTransport.feeds += flow {
            emit(snapshotEvent(session))
            awaitCancellation()
        }
        val closedController = AidenBotSessionController(
            botId = session.botId,
            transport = closedTransport,
            scope = backgroundScope,
            reconnectDelayMillis = 100L
        )
        closedController.start()
        runCurrent()
        advanceTimeBy(101L)
        runCurrent()
        assertEquals(2, closedTransport.eventOpens.size)
        assertNull("closed frame drops the cursor", closedTransport.eventOpens[1])
        closedController.stopFollowing()
        runCurrent()
    }

    @Test
    fun botSessionStopFollowingForgetsCursorForAReopenedChat() = runTest {
        val session = botSession()
        val transport = BotSyncTransport(session)
        transport.feeds += flow {
            emit(snapshotEvent(session))
            emit(AidenBotSessionEvent(session.botId, session.epoch, session.seq + 1, AidenBotSessionEventPayload.Partial("Working")))
            awaitCancellation()
        }
        transport.feeds += flow {
            emit(snapshotEvent(session))
            awaitCancellation()
        }
        val controller = AidenBotSessionController(
            botId = session.botId,
            transport = transport,
            scope = backgroundScope,
            reconnectDelayMillis = 100L
        )
        controller.start()
        runCurrent()
        controller.stopFollowing()
        runCurrent()
        controller.start()
        runCurrent()
        assertEquals(2, transport.eventOpens.size)
        assertNull("reopened chat starts from a fresh snapshot", transport.eventOpens[1])
        controller.stopFollowing()
        runCurrent()
    }

    // --- Helpers ---

    private fun runApproval(
        approvalId: String = "approval-1",
        summary: String = "Run tests",
        toolName: String = "run_command",
        canAllow: Boolean = true,
        scopes: List<AidenApprovalScope> = listOf(AidenApprovalScope.ONCE)
    ) = AidenRemoteRunApproval(
        approvalId = approvalId,
        summary = summary,
        toolCallId = "call-1",
        toolName = toolName,
        canAllow = canAllow,
        scopes = scopes
    )

    private fun runQuestion(promptId: String = "question-1", text: String = "Continue?") =
        AidenRemoteRunQuestion(
            promptId = promptId,
            questions = listOf(
                AidenRemoteQuestion(
                    question = text,
                    header = "Next",
                    multiSelect = false,
                    options = listOf(
                        AidenRemoteQuestionOption("Yes", "continue"),
                        AidenRemoteQuestionOption("No", "stop")
                    )
                )
            ),
            toolCallId = "call-2",
            expiresAt = null
        )

    private fun waitingPrompt(chatId: String, approvalId: String, summary: String) =
        AidenCurrentRunPrompt(
            protocolVersion = 1,
            chatId = chatId,
            runId = "run-1",
            state = "needs_approval",
            approvals = listOf(runApproval(approvalId = approvalId, summary = summary)),
            questions = emptyList()
        )

    private fun idlePrompt(chatId: String) =
        AidenCurrentRunPrompt(
            protocolVersion = 1,
            chatId = chatId,
            runId = null,
            state = null,
            approvals = emptyList(),
            questions = emptyList()
        )

    private fun runEvent(runId: String, kind: AidenRemoteRunEvent.Kind) =
        AidenRemoteRunEvent(
            streamId = runId,
            sequence = 1,
            timestamp = Instant.parse("2026-12-04T00:00:00Z"),
            terminal = false,
            kind = kind
        )

    private class PromptMachine(
        private val copy: AidenInboxPromptCopy,
        var supportsSnapshot: Boolean = true,
        var payloadTooLarge: Boolean = false
    ) {
        data class ApprovalAnswer(val key: AidenPendingPromptKey, val runId: String, val approvalId: String, val choice: AidenInboxApprovalChoice)
        data class QuestionAnswer(val key: AidenPendingPromptKey, val runId: String, val promptId: String, val reply: AidenInboxQuestionReply)

        val snapshotGates = ArrayDeque<CompletableDeferred<AidenCurrentRunPrompt>>()
        val snapshotKeys = mutableListOf<AidenPendingPromptKey>()
        val cancelledSnapshots = mutableListOf<AidenPendingPromptKey>()
        val eventKeys = mutableListOf<AidenPendingPromptKey>()
        val eventFlows = mutableMapOf<AidenPendingPromptKey, Flow<AidenRemoteRunEvent>>()
        val approvalAnswers = mutableListOf<ApprovalAnswer>()
        val questionAnswers = mutableListOf<QuestionAnswer>()
        val answeredKeys = mutableListOf<AidenPendingPromptKey>()
        val settlements = mutableListOf<Pair<AidenPendingPromptKey, AidenPendingPromptSettlement>>()
        var access: (AidenPendingPromptKey) -> AidenInboxPromptAccess = { AidenInboxPromptAccess() }
        var answerGate: CompletableDeferred<Unit>? = null
        var failure: Exception? = null
        var activeSnapshots = 0
            private set
        var maxActiveSnapshots = 0
            private set

        fun expectSnapshot(): CompletableDeferred<AidenCurrentRunPrompt> =
            CompletableDeferred<AidenCurrentRunPrompt>().also { snapshotGates.addLast(it) }

        val source: AidenPendingPromptSource
            get() = AidenPendingPromptSource(
                access = { key -> access(key) },
                events = { key ->
                    eventKeys += key
                    eventFlows[key] ?: emptyFlow()
                },
                snapshot = { key ->
                    if (!supportsSnapshot) {
                        null
                    } else {
                        AidenPendingPromptSnapshot {
                            snapshotKeys += key
                            activeSnapshots += 1
                            maxActiveSnapshots = maxOf(maxActiveSnapshots, activeSnapshots)
                            try {
                                if (payloadTooLarge) {
                                    throw AidenRemoteClientException.UnexpectedStatus(413)
                                }
                                val gate = snapshotGates.removeFirstOrNull()
                                    ?: throw IllegalStateException("unexpected snapshot fetch")
                                gate.await()
                            } catch (error: CancellationException) {
                                cancelledSnapshots += key
                                throw error
                            } finally {
                                activeSnapshots -= 1
                            }
                        }
                    }
                },
                respondToApproval = { key, runId, approvalId, choice ->
                    approvalAnswers += ApprovalAnswer(key, runId, approvalId, choice)
                    answerGate?.await()
                    failure?.let { throw it }
                },
                respondToQuestion = { key, runId, promptId, reply ->
                    questionAnswers += QuestionAnswer(key, runId, promptId, reply)
                    answerGate?.await()
                    failure?.let { throw it }
                },
                answered = { key -> answeredKeys += key },
                settled = { key, settlement -> settlements += key to settlement },
                copy = copy
            )
    }

    private fun botSession(epoch: String = "epoch_sync_01", seq: Long = 5) =
        AidenBotSession(
            botId = "bot_sync_01",
            epoch = epoch,
            seq = seq,
            state = AidenBotSessionState.IDLE,
            interrupted = false,
            entries = emptyList(),
            hasOlder = false,
            question = null,
            approval = null
        )

    private fun snapshotEvent(session: AidenBotSession) =
        AidenBotSessionEvent(session.botId, session.epoch, session.seq, AidenBotSessionEventPayload.Snapshot(session))

    private class BotSyncTransport(var currentSession: AidenBotSession) :
        AidenBotSessionTransport, AidenBotSessionResumeTransport {
        val feeds = ArrayDeque<Flow<AidenBotSessionEvent>>()
        val eventOpens = mutableListOf<String?>()
        val sessionReads = mutableListOf<String>()

        override suspend fun session(botId: String): AidenBotSession {
            sessionReads += botId
            return currentSession
        }

        override fun events(botId: String): Flow<AidenBotSessionEvent> = events(botId, null)

        override fun events(botId: String, lastEventId: String?): Flow<AidenBotSessionEvent> {
            eventOpens += lastEventId
            return feeds.removeFirstOrNull() ?: emptyFlow()
        }

        override suspend fun send(botId: String, text: String, key: UUID, whenBusy: AidenStreamInputMode?): AidenBotSessionSendResponse =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun resume(botId: String, key: UUID): AidenBotSessionStateView =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun dismiss(botId: String, key: UUID): AidenBotSessionStateView =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun stop(botId: String, key: UUID): AidenBotSessionStateView =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun answerQuestion(
            botId: String,
            waitId: String,
            request: AidenQuestionRespondRequest,
            key: UUID
        ): AidenBotQuestionAnswerReceipt = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun requestConnection(botId: String, pluginId: String, key: UUID): AidenBotConnectionRequestReceipt =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun respondToApproval(
            waitId: String,
            decision: AidenApprovalDecision,
            key: UUID
        ): AidenApprovalResponse = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun respondToRoutineProposal(
            botId: String,
            proposalId: String,
            decision: AidenBotRoutineProposalDecision,
            key: UUID
        ): AidenBotRoutineProposalRespondResult = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun respondPlan(
            botId: String,
            planId: String,
            request: AidenBotPlanRespondRequest,
            key: UUID
        ): AidenBotPlanRespondReceipt = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun answerAccessRequest(
            botId: String,
            waitId: String,
            request: AidenBotAccessAnswerRequest,
            key: UUID
        ): AidenBotAccessAnswerReceipt = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun answerHandoff(
            botId: String,
            waitId: String,
            request: AidenBotHandoffAnswerRequest,
            key: UUID
        ): AidenBotHandoffAnswerReceipt = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun openHandoffOnMac(botId: String, waitId: String, key: UUID): AidenBotHandoffOpenOnMacReceipt =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun actOnIssue(
            botId: String,
            issueId: String,
            request: AidenBotIssueActRequest,
            key: UUID
        ): AidenBotIssueActReceipt = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun respondToSettingsChange(
            botId: String,
            changeId: String,
            decision: AidenBotSettingsChangeDecision
        ): AidenBotSettingsChangeRespondResult = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun respondToSkillProposal(
            botId: String,
            proposalId: String,
            decision: AidenBotSkillProposalDecision
        ): AidenBotSkillProposalRespondResult = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun respondToLesson(
            botId: String,
            lessonId: String,
            decision: AidenBotLessonDecision
        ): AidenBotLessonRespondResult = throw AidenRemoteClientException.InvalidResponse()

        override suspend fun removeLesson(botId: String, lessonId: String): AidenBotLessonRespondResult =
            throw AidenRemoteClientException.InvalidResponse()

        override suspend fun undoLearning(botId: String, changeId: String): AidenBotLearningUndoResult =
            throw AidenRemoteClientException.InvalidResponse()
    }
}
