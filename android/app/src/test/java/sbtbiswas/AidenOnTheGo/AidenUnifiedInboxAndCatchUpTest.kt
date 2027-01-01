package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import okhttp3.OkHttpClient
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptKey
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSettlement
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSnapshot
import sbtbiswas.AidenOnTheGo.features.remote.AidenPendingPromptSource
import sbtbiswas.AidenOnTheGo.features.shell.AidenInboxDisplayPill
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxStore
import sbtbiswas.AidenOnTheGo.features.shell.aidenInboxDisplayPill
import sbtbiswas.AidenOnTheGo.features.shell.aidenInboxDisplaySections
import sbtbiswas.AidenOnTheGo.features.shell.aidenInboxSegmentForPill
import sbtbiswas.AidenOnTheGo.features.shell.aidenInboxSegmentLabelRes
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxQuestionReply
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenBotAttention
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpEnding
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpQueue
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestion
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestionOption
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInbox
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxRowState
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSectionKind
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteProtocol
import java.time.Duration
import java.time.Instant

@OptIn(ExperimentalCoroutinesApi::class)
class AidenUnifiedInboxAndCatchUpTest {
    private val now = Instant.parse("2026-12-04T12:00:00Z")

    private fun ago(minutes: Long): Instant = now.minus(Duration.ofMinutes(minutes))

    private fun workspace(id: String = "ws_main", name: String = "Aiden Agent") = AidenWorkspace(
        id = id,
        name = name,
        permission = AidenWorkspacePermission.FULL,
        memoryEnabled = true,
        hasFolder = true,
        isManagedWorktree = false,
        noWorkspace = false,
        createdAt = now.minus(Duration.ofDays(30)),
        updatedAt = now,
        revision = "rev_$id"
    )

    private fun chat(
        id: String,
        updatedAt: Instant = ago(5),
        workspaceId: String = "ws_main",
        title: String = "Chat $id",
        rowState: String? = null,
        unread: Boolean = false,
        failed: Boolean = false,
        activity: AidenChatSummaryActivity = if (rowState != null) {
            AidenChatSummaryActivity.ACTIVE
        } else {
            AidenChatSummaryActivity.IDLE
        },
        attentionSince: Instant? = if (rowState == "needs_approval" || rowState == "needs_input") updatedAt else null,
        runStartedAt: Instant? = if (rowState == "working") updatedAt else null,
        lastAssistantAt: Instant? = updatedAt,
        pinnedAt: Instant? = null,
        doneAt: Instant? = null,
        snoozedUntil: Instant? = null,
        revision: String = "rev_$id"
    ): AidenChatSummary = AidenChatSummary(
        id = id,
        workspaceId = workspaceId,
        title = title,
        titlePending = false,
        createdAt = updatedAt.minus(Duration.ofDays(2)),
        updatedAt = updatedAt,
        revision = revision,
        activity = activity,
        rowStateWire = rowState,
        unread = unread,
        lastRunFailed = failed,
        attentionSince = attentionSince,
        runStartedAt = runStartedAt,
        lastAssistantAt = lastAssistantAt,
        pinnedAt = pinnedAt,
        doneAt = doneAt,
        snoozedUntil = snoozedUntil
    )

    private fun bot(
        id: String,
        name: String = "Bot $id",
        updatedAt: Instant = ago(5),
        sessionState: AidenBotSessionState? = null,
        needsYou: Boolean = false,
        issueCount: Int? = null,
        purpose: String = "Helps with the daily work"
    ): AidenBotSummary = AidenBotSummary(
        id = id,
        name = name,
        purpose = purpose,
        avatar = AidenBotAvatarView(
            semantic = AidenBotSemanticAvatar.Recipe(
                AidenBotAvatarRecipe(shape = AidenBotAvatarShape.ORB, color = AidenBotAvatarColor.LILAC)
            )
        ),
        health = AidenBotHealth.READY,
        sessionState = sessionState,
        issueCount = issueCount,
        needsYou = needsYou,
        createdAt = updatedAt.minus(Duration.ofDays(2)),
        updatedAt = updatedAt,
        revision = "rev_$id"
    )

    private fun host(
        instanceId: String,
        machineName: String = instanceId,
        deviceId: String = "device_$instanceId",
        online: Boolean = true,
        chats: List<AidenChatSummary> = emptyList(),
        bots: List<AidenBotSummary> = emptyList(),
        workspaces: List<AidenWorkspace> = listOf(workspace()),
        blocked: Boolean = false
    ) = AidenUnifiedInboxHostInput(
        instanceId = instanceId,
        deviceId = deviceId,
        machineName = machineName,
        isOnline = online,
        chats = chats,
        bots = bots,
        workspaces = workspaces,
        isBlocked = blocked
    )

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

    @Test
    fun multiHostAggregationOrdersSectionsAcrossMachinesAndMarksMachineBadges() {
        val studioChats = listOf(
            chat(
                "studio_approval",
                title = "Deploy the docs site",
                updatedAt = ago(20),
                rowState = "needs_approval"
            ),
            chat(
                "studio_question",
                title = "Which branch?",
                updatedAt = ago(15),
                workspaceId = "ws_notes",
                rowState = "needs_input"
            ),
            chat(
                "studio_failed",
                title = "Nightly test run",
                updatedAt = ago(40),
                unread = true,
                failed = true
            ),
            chat(
                "studio_working",
                title = "Indexing the repository",
                updatedAt = ago(4),
                rowState = "working",
                runStartedAt = ago(4)
            ),
            chat(
                "studio_pinned",
                title = "Release checklist",
                updatedAt = ago(180),
                pinnedAt = ago(120)
            ),
            chat(
                "studio_update",
                title = "Summarize the review",
                updatedAt = ago(5),
                unread = true,
                lastAssistantAt = ago(5)
            ),
            chat(
                "studio_earlier",
                title = "Refactor the sidebar",
                updatedAt = ago(60),
                workspaceId = "ws_notes"
            ),
            chat(
                "studio_old",
                title = "Older than the window",
                updatedAt = now.minus(Duration.ofDays(10))
            ),
            chat(
                "studio_done",
                title = "Recovery Done",
                updatedAt = ago(15),
                doneAt = ago(15),
                lastAssistantAt = ago(40)
            ),
            chat(
                "shared",
                title = "Shared name on Studio",
                updatedAt = ago(30),
                rowState = "needs_approval"
            )
        )
        val studioBots = listOf(
            bot("bot_needs", name = "Chief", updatedAt = ago(12), needsYou = true, issueCount = 2),
            bot("bot_interrupted", name = "Scout", updatedAt = ago(11), sessionState = AidenBotSessionState.INTERRUPTED),
            bot("bot_running", name = "Watcher", updatedAt = ago(6), sessionState = AidenBotSessionState.RUNNING),
            bot("bot_idle", name = "Quiet", updatedAt = ago(6))
        )
        val laptopChats = listOf(
            chat(
                "shared",
                title = "Shared name on Laptop",
                updatedAt = ago(10),
                rowState = "needs_approval"
            ),
            chat(
                "laptop_working",
                title = "Building the app",
                updatedAt = ago(8),
                rowState = "working",
                runStartedAt = ago(8)
            ),
            chat(
                "laptop_update",
                title = "Morning brief",
                updatedAt = ago(2),
                unread = true,
                lastAssistantAt = ago(2)
            ),
            chat(
                "laptop_earlier",
                title = "Weekly notes",
                updatedAt = ago(120)
            ),
            chat(
                "laptop_done",
                title = "Done on Laptop",
                updatedAt = ago(5),
                doneAt = ago(5),
                lastAssistantAt = ago(30)
            )
        )
        val laptopBots = listOf(
            bot("laptop_bot_running", name = "Reviewer", updatedAt = ago(1), sessionState = AidenBotSessionState.RUNNING)
        )
        val hosts = listOf(
            host(
                instanceId = "mac-studio",
                machineName = "Studio Mac",
                chats = studioChats,
                bots = studioBots,
                workspaces = listOf(workspace("ws_main", "Aiden Agent"), workspace("ws_notes", "Notes"))
            ),
            host(
                instanceId = "macbook",
                machineName = "MacBook Pro",
                chats = laptopChats,
                bots = laptopBots,
                workspaces = listOf(workspace("ws_main", "Aiden Agent"))
            )
        )

        val snapshot = AidenUnifiedInbox.make(hosts, now)
        assertEquals(2, snapshot.machineCount)
        assertTrue(snapshot.showsMachineBadges)
        assertTrue(snapshot.needsYouCount == 7)
        assertTrue(snapshot.needsYou.all { it.showsMachineBadge })
        assertTrue(snapshot.running.all { it.showsMachineBadge })
        assertTrue(snapshot.recent.all { it.showsMachineBadge })
        assertTrue(snapshot.done.all { it.showsMachineBadge })

        // Needs you: approval tier (oldest first), then question/bot tier, then failed tier.
        assertEquals(
            listOf(
                "mac-studio:shared",
                "mac-studio:studio_approval",
                "macbook:shared",
                "mac-studio:studio_question",
                "mac-studio:bot_needs",
                "mac-studio:bot_interrupted",
                "mac-studio:studio_failed"
            ),
            snapshot.needsYou.map { "${it.instanceId}:${it.id}" }
        )
        assertEquals(
            AidenUnifiedInboxRowState.NEEDS_APPROVAL,
            snapshot.needsYou.first { it.id == "studio_approval" }.rowState
        )
        assertEquals(
            AidenUnifiedInboxRowState.NEEDS_INPUT,
            snapshot.needsYou.first { it.id == "studio_question" }.rowState
        )
        assertEquals(
            AidenUnifiedInboxRowState.FAILED,
            snapshot.needsYou.first { it.id == "studio_failed" }.rowState
        )
        val sharedStudio = snapshot.needsYou.first { it.instanceId == "mac-studio" && it.id == "shared" }
        val sharedLaptop = snapshot.needsYou.first { it.instanceId == "macbook" && it.id == "shared" }
        assertNotEquals(sharedStudio.key, sharedLaptop.key)
        assertEquals("Studio Mac", sharedStudio.machineName)
        assertEquals("MacBook Pro", sharedLaptop.machineName)

        // Running: online chats and Bots interleaved by oldest start/update.
        assertEquals(
            listOf("laptop_working", "bot_running", "studio_working", "laptop_bot_running"),
            snapshot.running.map { it.id }
        )
        assertTrue(snapshot.running.all { it.rowState == AidenUnifiedInboxRowState.RUNNING })

        // Pinned, updates and earlier keep their newest-first ordering.
        assertEquals(listOf("studio_pinned"), snapshot.pinned.map { it.id })
        assertEquals(listOf("laptop_update", "studio_update"), snapshot.updates.map { it.id })
        assertEquals(listOf("studio_earlier", "laptop_earlier"), snapshot.earlier.map { it.id })
        assertTrue(snapshot.pinned.single().pinned)
        assertEquals("Aiden Agent", snapshot.pinned.single().workspaceName)
        assertEquals("Notes", snapshot.needsYou.first { it.id == "studio_question" }.workspaceName)
        assertEquals("Aiden Agent", snapshot.updates.first { it.id == "studio_update" }.workspaceName)
        // The stale row fell outside the recent window.
        assertTrue(snapshot.recent.none { it.id == "studio_old" })

        // Done is newest first and only holds while nothing newer arrived.
        assertEquals(listOf("laptop_done", "studio_done"), snapshot.done.map { it.id })
        assertTrue(snapshot.done.all { it.rowState == AidenUnifiedInboxRowState.IDLE })

        // Bot rows: needs-you reason, running reason, and idle Bot left out.
        val botNeeds = snapshot.needsYou.first { it.id == "bot_needs" }
        assertTrue(botNeeds.isBot)
        assertEquals("2 things need you", botNeeds.subtitle)
        assertEquals("2 things need you", AidenBotAttention.reason(botNeeds.botSummary!!))
        assertEquals(AidenUnifiedInboxRowState.NEEDS_INPUT, botNeeds.rowState)
        assertNull(botNeeds.workspaceName)
        assertTrue(snapshot.needsYou.none { it.id == "bot_idle" })
        assertTrue(snapshot.running.none { it.id == "bot_idle" })
        assertTrue(snapshot.recent.none { it.id == "bot_idle" })
        assertEquals("Working", AidenBotAttention.reason(snapshot.running.first { it.id == "bot_running" }.botSummary!!))
    }

    @Test
    fun offlineBlockedAndDuplicateHostsAreHandledWithoutLeakingCounts() {
        val online = host(
            instanceId = "mac-online",
            chats = listOf(chat("online_approval", updatedAt = ago(5), rowState = "needs_approval")),
            bots = listOf(bot("online_bot", updatedAt = ago(3), needsYou = true))
        )
        val offline = host(
            instanceId = "mac-offline",
            machineName = "Offline Mac",
            online = false,
            chats = listOf(
                chat("offline_approval", updatedAt = ago(10), rowState = "needs_approval"),
                chat("offline_working", updatedAt = ago(4), rowState = "working", runStartedAt = ago(4)),
                chat("offline_pinned_working", updatedAt = ago(6), rowState = "working", runStartedAt = ago(6), pinnedAt = ago(20)),
                chat("offline_done", updatedAt = ago(8), doneAt = ago(8), lastAssistantAt = ago(20))
            ),
            bots = listOf(
                bot("offline_needs_bot", updatedAt = ago(7), needsYou = true),
                bot("offline_running_bot", updatedAt = ago(2), sessionState = AidenBotSessionState.RUNNING)
            )
        )
        val blocked = host(
            instanceId = "mac-blocked",
            blocked = true,
            chats = listOf(chat("blocked_approval", updatedAt = ago(1), rowState = "needs_approval"))
        )
        val duplicateFirst = host(
            instanceId = "mac-duplicate",
            deviceId = "device_same",
            chats = listOf(chat("first_copy", updatedAt = ago(2), rowState = "needs_input"))
        )
        val duplicateSecond = host(
            instanceId = "mac-duplicate",
            deviceId = "device_same",
            chats = listOf(chat("second_copy", updatedAt = ago(1), rowState = "needs_approval"))
        )

        val snapshot = AidenUnifiedInbox.make(
            listOf(online, offline, blocked, duplicateFirst, duplicateSecond),
            now
        )
        assertEquals(3, snapshot.machineCount)
        assertTrue(snapshot.showsMachineBadges)
        // Only online hosts' Needs-you rows count toward the badge; offline rows and blocked hosts don't.
        assertEquals(3, snapshot.needsYouCount)
        assertEquals(
            listOf("offline_approval", "online_approval", "offline_needs_bot", "online_bot", "first_copy"),
            snapshot.needsYou.map { it.id }
        )
        // Offline runs aren't confirmed: they stay in Recent, not Running.
        val runningIds = snapshot.running.map { it.id }
        assertFalse("offline_working" in runningIds)
        assertFalse("offline_running_bot" in runningIds)
        assertTrue(snapshot.updates.any { it.id == "offline_working" })
        assertTrue(snapshot.pinned.any { it.id == "offline_pinned_working" && it.pinned })
        assertFalse(snapshot.pinned.any { it.id == "offline_working" })
        // Offline Done rows still list; blocked and duplicate hosts do not leak.
        assertTrue(snapshot.done.any { it.id == "offline_done" })
        assertTrue(snapshot.needsYou.none { it.id == "blocked_approval" })
        assertTrue(snapshot.needsYou.none { it.id == "second_copy" })
        assertTrue(snapshot.needsYou.any { it.id == "first_copy" })
        // Offline rows keep their machine badge and are marked offline.
        assertFalse(snapshot.needsYou.first { it.id == "offline_approval" }.isOnline)
        assertEquals("Offline Mac", snapshot.needsYou.first { it.id == "offline_approval" }.machineName)

        // A single host never shows machine badges.
        val single = AidenUnifiedInbox.make(listOf(online), now)
        assertEquals(1, single.machineCount)
        assertFalse(single.showsMachineBadges)
        assertFalse(single.needsYou.first().showsMachineBadge)
    }

    @Test
    fun segmentsFilterEntriesAndSectionsAcrossConnectedMacs() = runTest {
        val studio = host(
            instanceId = "mac-studio",
            machineName = "Studio Mac",
            chats = listOf(
                chat("approval", updatedAt = ago(10), rowState = "needs_approval"),
                chat("question", updatedAt = ago(5), rowState = "needs_input"),
                chat("working", updatedAt = ago(4), rowState = "working"),
                chat("pinned", updatedAt = ago(180), pinnedAt = ago(120)),
                chat("update", updatedAt = ago(2), unread = true),
                chat("earlier", updatedAt = ago(70)),
                chat("done", updatedAt = ago(30), doneAt = ago(30), lastAssistantAt = ago(40))
            ),
            bots = listOf(bot("bot_run", updatedAt = ago(1), sessionState = AidenBotSessionState.RUNNING))
        )
        val laptop = host(
            instanceId = "macbook",
            machineName = "MacBook Pro",
            chats = listOf(
                chat("laptop_question", updatedAt = ago(1), rowState = "needs_input"),
                chat("laptop_update", updatedAt = ago(1), unread = true)
            )
        )
        val store = AidenUnifiedInboxStore(
            scope = backgroundScope,
            now = { now }
        )
        store.setHosts(listOf(studio, laptop))

        val initial = store.state.value
        assertEquals(AidenInboxSegment.NEEDS_YOU, initial.segment)
        assertEquals(3, initial.needsYouCount)
        assertEquals(2, initial.runningCount)
        assertEquals(listOf("approval", "question", "laptop_question"), initial.entries.map { it.id })
        assertEquals(listOf(AidenUnifiedInboxSectionKind.NEEDS_YOU), initial.sections.map { it.kind })

        store.setSegment(AidenInboxSegment.RUNNING)
        val running = store.state.value
        assertEquals(2, running.runningCount)
        assertEquals(listOf("working", "bot_run"), running.entries.map { it.id })
        assertEquals(listOf(AidenUnifiedInboxSectionKind.RUNNING), running.sections.map { it.kind })

        store.setSegment(AidenInboxSegment.RECENT)
        val recent = store.state.value
        assertEquals(listOf("pinned", "laptop_update", "update", "earlier"), recent.entries.map { it.id })
        assertEquals(
            listOf(
                AidenUnifiedInboxSectionKind.PINNED,
                AidenUnifiedInboxSectionKind.UPDATES,
                AidenUnifiedInboxSectionKind.EARLIER
            ),
            recent.sections.map { it.kind }
        )
        assertEquals(listOf("pinned"), recent.sections[0].entries.map { it.id })
        assertEquals(listOf("laptop_update", "update"), recent.sections[1].entries.map { it.id })
        assertEquals(listOf("earlier"), recent.sections[2].entries.map { it.id })

        store.setSegment(AidenInboxSegment.DONE)
        val done = store.state.value
        assertEquals(listOf("done"), done.entries.map { it.id })
        assertEquals(listOf(AidenUnifiedInboxSectionKind.DONE), done.sections.map { it.kind })
        assertTrue(done.showsMachineBadges)
        assertTrue(done.entries.single().showsMachineBadge)
    }

    @Test
    fun catchUpQueueIsDeterministicWalksOnlyOnlineNeedsYouRowsAndReportsEnding() {
        val studio = host(
            instanceId = "mac-studio",
            chats = listOf(
                chat("approval_a", updatedAt = ago(20), rowState = "needs_approval"),
                chat("question_a", updatedAt = ago(10), rowState = "needs_input"),
                chat("working_a", updatedAt = ago(5), rowState = "working"),
                chat("earlier_a", updatedAt = ago(60))
            ),
            bots = listOf(bot("bot_needs_a", updatedAt = ago(8), needsYou = true))
        )
        val laptop = host(
            instanceId = "macbook",
            chats = listOf(
                chat("approval_b", updatedAt = ago(15), rowState = "needs_approval"),
                chat("question_b", updatedAt = ago(2), rowState = "needs_input")
            )
        )
        val offline = host(
            instanceId = "mac-offline",
            online = false,
            chats = listOf(chat("offline_approval", updatedAt = ago(1), rowState = "needs_approval"))
        )
        val snapshot = AidenUnifiedInbox.make(listOf(studio, laptop, offline), now)
        val expectedOrder = listOf("approval_a", "approval_b", "offline_approval", "question_a", "bot_needs_a", "question_b")
        assertEquals(expectedOrder, snapshot.needsYou.map { it.id })

        // Reversing the input order must not change the queue.
        val reversed = AidenUnifiedInbox.make(listOf(offline, laptop, studio), now)
        val queue = AidenCatchUpQueue(reversed.needsYou)
        assertEquals(listOf("approval_a", "approval_b", "question_a", "bot_needs_a", "question_b"), queue.entries.map { it.id })
        assertEquals(5, queue.totalCount)
        assertEquals(5, queue.remainingCount)
        assertEquals("approval_a", queue.current?.id)
        assertEquals(4, queue.remainingAfterCurrent)

        val visited = mutableListOf<String>()
        while (true) {
            val next = queue.advance() ?: break
            visited += next.id
        }
        assertEquals(listOf("approval_b", "question_a", "bot_needs_a", "question_b"), visited)
        assertNull(queue.current)
        assertTrue(queue.isFinished)
        assertEquals(0, queue.remainingCount)
        assertEquals(AidenCatchUpEnding.ALL_CAUGHT_UP, queue.finish())

        val skipped = AidenCatchUpQueue(snapshot.needsYou)
        assertEquals("approval_b", skipped.skip()?.id)
        assertEquals(1, skipped.skippedCount)
        while (skipped.advance() != null) Unit
        assertEquals(AidenCatchUpEnding.LEFT_EARLY, skipped.finish())

        val leftEarly = AidenCatchUpQueue(snapshot.needsYou)
        assertEquals("approval_a", leftEarly.current?.id)
        assertEquals(AidenCatchUpEnding.LEFT_EARLY, leftEarly.finish())

        val empty = AidenCatchUpQueue(emptyList())
        assertNull(empty.current)
        assertEquals(0, empty.remainingCount)
        assertEquals(AidenCatchUpEnding.ALL_CAUGHT_UP, empty.finish())
    }

    @Test
    fun storeCatchUpStartsAdvancesSkipsFinishesAndDismisses() = runTest {
        val hosts = listOf(
            host(
                instanceId = "mac-studio",
                chats = listOf(
                    chat("first", updatedAt = ago(20), rowState = "needs_approval"),
                    chat("third", updatedAt = ago(5), rowState = "needs_input")
                )
            ),
            host(
                instanceId = "macbook",
                chats = listOf(chat("second", updatedAt = ago(10), rowState = "needs_approval"))
            )
        )
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })
        store.setHosts(hosts)

        assertEquals("first", store.startCatchUp()?.id)
        val active = store.state.value
        assertNotNull(active.catchUpQueue)
        assertEquals("first", active.catchUpCurrent?.id)
        assertEquals(3, active.catchUpRemainingCount)
        assertNull(active.catchUpEnding)

        assertEquals("second", store.advanceCatchUp()?.id)
        assertEquals("second", store.state.value.catchUpCurrent?.id)
        assertEquals(2, store.state.value.catchUpRemainingCount)

        assertEquals("third", store.advanceCatchUp()?.id)
        assertNull(store.advanceCatchUp())
        val finished = store.state.value
        assertNull(finished.catchUpQueue)
        assertNull(finished.catchUpCurrent)
        assertEquals(0, finished.catchUpRemainingCount)
        assertEquals(AidenCatchUpEnding.ALL_CAUGHT_UP, finished.catchUpEnding)

        store.dismissCatchUpEnding()
        assertNull(store.state.value.catchUpEnding)

        // Leaving early reports LEFT_EARLY; skipping is remembered as left behind too.
        assertEquals("first", store.startCatchUp()?.id)
        assertEquals(AidenCatchUpEnding.LEFT_EARLY, store.finishCatchUp())
        assertEquals(AidenCatchUpEnding.LEFT_EARLY, store.state.value.catchUpEnding)
        store.dismissCatchUpEnding()

        assertEquals("first", store.startCatchUp()?.id)
        assertEquals("second", store.skipCatchUp()?.id)
        assertEquals("third", store.skipCatchUp()?.id)
        assertNull(store.skipCatchUp())
        assertEquals(AidenCatchUpEnding.LEFT_EARLY, store.state.value.catchUpEnding)
    }

    @Test
    fun catchUpSkipsDeadHostsMidRunAndAutoAdvancesWhenHostsChange() = runTest {
        val studio = host(
            instanceId = "mac-studio",
            chats = listOf(
                chat("first", updatedAt = ago(20), rowState = "needs_approval"),
                chat("third", updatedAt = ago(5), rowState = "needs_input")
            )
        )
        val laptop = host(
            instanceId = "macbook",
            chats = listOf(chat("second", updatedAt = ago(10), rowState = "needs_approval"))
        )
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })

        // Advancing skips an offline host's queued row.
        store.setHosts(listOf(studio, laptop))
        assertEquals("first", store.startCatchUp()?.id)
        store.setHosts(listOf(studio, laptop.copy(isOnline = false)))
        assertEquals("third", store.advanceCatchUp()?.id)
        assertEquals("third", store.state.value.catchUpCurrent?.id)
        assertEquals(1, store.state.value.catchUpRemainingCount)

        // The current host going offline finishes Catch Up when no online host remains.
        store.setHosts(listOf(studio.copy(isOnline = false), laptop.copy(isOnline = false)))
        assertNull(store.state.value.catchUpQueue)
        assertNull(store.state.value.catchUpCurrent)
        assertEquals(AidenCatchUpEnding.ALL_CAUGHT_UP, store.state.value.catchUpEnding)

        // Unpairing the current host auto-advances; advancing past the removed host finishes.
        store.dismissCatchUpEnding()
        store.setHosts(listOf(studio, laptop))
        assertEquals("first", store.startCatchUp()?.id)
        store.removeHost("mac-studio")
        assertEquals("second", store.state.value.catchUpCurrent?.id)
        assertNull(store.advanceCatchUp())
        assertNull(store.state.value.catchUpQueue)
        assertEquals(AidenCatchUpEnding.ALL_CAUGHT_UP, store.state.value.catchUpEnding)

        // Blocking the current host's machine auto-advances past its rows too.
        store.dismissCatchUpEnding()
        store.setHosts(listOf(studio, laptop))
        assertEquals("first", store.startCatchUp()?.id)
        store.setHosts(listOf(studio.copy(isBlocked = true), laptop))
        assertEquals("second", store.state.value.catchUpCurrent?.id)
        store.finishCatchUp()
        store.dismissCatchUpEnding()

        // Skipping while the next host is offline skips dead rows and leaves the run early.
        store.setHosts(listOf(studio, laptop))
        assertEquals("first", store.startCatchUp()?.id)
        store.setHosts(listOf(studio, laptop.copy(isOnline = false)))
        assertEquals("third", store.skipCatchUp()?.id)
        assertEquals("third", store.state.value.catchUpCurrent?.id)
        store.setHosts(listOf(studio.copy(isBlocked = true), laptop.copy(isOnline = false)))
        assertNull(store.state.value.catchUpQueue)
        assertEquals(AidenCatchUpEnding.LEFT_EARLY, store.state.value.catchUpEnding)
    }

    @Test
    fun machineFilterScopesVisibleRowsWhileKeepingGlobalCountsAndResetsOnUnpair() = runTest {
        val studio = host(
            instanceId = "mac-studio",
            machineName = "Studio Mac",
            chats = listOf(
                chat("studio_approval", updatedAt = ago(20), rowState = "needs_approval"),
                chat("studio_update", updatedAt = ago(2), unread = true),
                chat("studio_done", updatedAt = ago(30), doneAt = ago(30), lastAssistantAt = ago(40))
            )
        )
        val laptop = host(
            instanceId = "macbook",
            machineName = "MacBook Pro",
            chats = listOf(
                chat("laptop_approval", updatedAt = ago(10), rowState = "needs_input"),
                chat("laptop_update", updatedAt = ago(1), unread = true),
                chat("laptop_done", updatedAt = ago(20), doneAt = ago(20), lastAssistantAt = ago(25))
            )
        )
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })
        store.setHosts(listOf(studio, laptop))
        assertNull(store.state.value.selectedMachineId)
        assertEquals(2, store.state.value.needsYouCount)
        assertEquals(listOf("studio_approval", "laptop_approval"), store.state.value.entries.map { it.id })

        store.selectMachine("macbook")
        val filteredNeedsYou = store.state.value
        assertEquals("macbook", filteredNeedsYou.selectedMachineId)
        assertEquals(2, filteredNeedsYou.needsYouCount)
        assertEquals(listOf("laptop_approval"), filteredNeedsYou.entries.map { it.id })
        assertEquals(
            listOf("laptop_approval"),
            filteredNeedsYou.sections.flatMap { it.entries }.map { it.id }
        )

        store.setSegment(AidenInboxSegment.RECENT)
        val filteredRecent = store.state.value
        assertEquals(listOf("laptop_update"), filteredRecent.entries.map { it.id })
        assertEquals(listOf(AidenUnifiedInboxSectionKind.UPDATES), filteredRecent.sections.map { it.kind })
        assertEquals(listOf("laptop_update"), filteredRecent.sections.single().entries.map { it.id })

        store.setSegment(AidenInboxSegment.DONE)
        assertEquals(listOf("laptop_done"), store.state.value.entries.map { it.id })

        store.selectMachine(null)
        assertEquals(listOf("laptop_done", "studio_done"), store.state.value.entries.map { it.id })

        store.selectMachine("macbook")
        store.removeHost("macbook")
        val afterUnpair = store.state.value
        assertNull(afterUnpair.selectedMachineId)
        assertEquals(1, afterUnpair.needsYouCount)
        assertEquals(listOf("studio_done"), afterUnpair.entries.map { it.id })
    }

    @Test
    fun promptAccessFailsClosedUntilHostServerInfoArrives() = runTest {
        val capabilities = listOf(
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.RUNS_OBSERVE,
            AidenRemoteCapability.RUNS_CONTROL,
            AidenRemoteCapability.APPROVAL_RESPOND,
            AidenRemoteCapability.QUESTIONS_RESPOND,
            AidenRemoteCapability.SCHEDULE_WRITE
        )
        val installation = AidenInstallation(
            instanceId = "mac-studio",
            deviceId = "device_mac-studio",
            name = "Studio Mac",
            endpoint = "https://demo-studio.aiden.local/api/aiden/v1",
            serverSpkiSha256 = "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            deviceCapabilities = capabilities,
            serverCapabilities = capabilities,
            createdAt = now
        )
        val server = AidenServer(
            instanceId = "mac-studio",
            name = "Studio Mac",
            capabilities = capabilities,
            serverCapabilities = capabilities,
            features = listOf(AidenRemoteProtocol.PHONE_RUN_CONTROL_FEATURE),
            serverTime = now
        )
        val client = AidenRemoteClient(
            endpoint = "https://demo-studio.aiden.local/api/aiden/v1",
            credential = null,
            customOkHttpClient = OkHttpClient.Builder()
                .addInterceptor { throw java.io.IOException("network disabled in test") }
                .build()
        )
        val baseHost = AidenUnifiedInboxHostInput(
            instanceId = "mac-studio",
            deviceId = "device_mac-studio",
            machineName = "Studio Mac",
            isOnline = true,
            chats = listOf(chat("approval_chat", updatedAt = ago(5), rowState = "needs_approval")),
            workspaces = listOf(workspace()),
            client = client,
            supportsPromptSnapshot = false,
            installation = installation,
            server = server
        )
        val key = AidenPendingPromptKey("mac-studio", "approval_chat")
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })

        // Installation is known but /server has not answered: access fails closed.
        store.setHosts(listOf(baseHost.copy(server = null)))
        assertEquals(1, store.state.value.needsYouCount)
        assertNull(store.state.value.promptEntries[key])
        assertFalse(store.state.value.showsPromptCard(store.state.value.needsYou.single()))

        // Once /server info arrives, negotiated access lets the card load.
        store.setHosts(listOf(baseHost))
        assertEquals(AidenInboxPromptCardState.Loading(asksApproval = true), store.state.value.promptEntries[key])

        store.stopReading()
        runCurrent()

        // A later refresh without server info closes access again.
        store.setHosts(listOf(baseHost.copy(server = null)))
        assertNull(store.state.value.promptEntries[key])
    }

    @Test
    fun storeLoadsInlinePromptsAcrossHostsWithSnapshotAndSseFallbackAndAnswersInPlace() = runTest {
        val machine = PromptMachine(promptCopy)
        val studio = host(
            instanceId = "mac-studio",
            machineName = "Studio Mac",
            chats = listOf(
                chat("approval_chat", title = "Run tests", updatedAt = ago(5), rowState = "needs_approval")
            )
        )
        val laptop = host(
            instanceId = "macbook",
            machineName = "MacBook Pro",
            chats = listOf(
                chat("question_chat", title = "Which branch?", updatedAt = ago(6), rowState = "needs_input")
            )
        )
        val offline = host(
            instanceId = "mac-offline",
            online = false,
            chats = listOf(chat("offline_chat", updatedAt = ago(1), rowState = "needs_approval"))
        )
        val hosts = listOf(studio, laptop, offline)
        val studioGate = machine.expectSnapshot()
        machine.eventFlows[AidenPendingPromptKey("macbook", "question_chat")] = flow {
            emit(
                runEvent(
                    "run-question",
                    AidenRemoteRunEvent.Kind.QuestionRequired(question("prompt-1", "Continue?"))
                )
            )
            awaitCancellation()
        }
        val store = AidenUnifiedInboxStore(
            scope = backgroundScope,
            inboxPromptCopy = promptCopy,
            promptSource = machine.source,
            now = { now },
            settleDelayMillis = 20L
        )
        store.setHosts(hosts)
        val initial = store.state.value
        val studioKey = AidenPendingPromptKey("mac-studio", "approval_chat")
        val laptopKey = AidenPendingPromptKey("macbook", "question_chat")
        val offlineKey = AidenPendingPromptKey("mac-offline", "offline_chat")
        assertEquals(2, initial.needsYouCount)
        assertEquals(
            AidenInboxPromptCardState.Loading(asksApproval = true),
            initial.promptEntries[studioKey]
        )
        assertEquals(
            AidenInboxPromptCardState.Loading(asksApproval = false),
            initial.promptEntries[laptopKey]
        )
        assertNull(initial.promptEntries[offlineKey])
        val studioEntry = initial.needsYou.first { it.id == "approval_chat" }
        val laptopEntry = initial.needsYou.first { it.id == "question_chat" }
        val offlineEntry = initial.needsYou.first { it.id == "offline_chat" }
        assertTrue(studioEntry.showsMachineBadge)
        assertTrue(laptopEntry.showsMachineBadge)
        assertFalse(initial.showsPromptCard(offlineEntry))

        runCurrent()
        // Studio uses runs:prompt-snapshot; Laptop has no snapshot and falls back to SSE.
        assertEquals(listOf(studioKey), machine.snapshotKeys)
        assertEquals(listOf(laptopKey), machine.eventKeys)

        studioGate.complete(waitingPrompt("approval_chat", "approval-1", "Run tests"))
        runCurrent()
        advanceTimeBy(100L)
        runCurrent()

        val loadedStudio = store.state.value.promptEntries[studioKey] as AidenInboxPromptCardState.Approval
        assertEquals("Run tests", loadedStudio.headline)
        val loadedLaptop = store.state.value.promptEntries[laptopKey] as AidenInboxPromptCardState.Question
        assertEquals("Continue?", loadedLaptop.headline)
        assertEquals(listOf("Yes", "No"), loadedLaptop.replies.map { it.answer })
        assertTrue(store.state.value.showsPromptCard(studioEntry))
        assertTrue(store.state.value.showsPromptCard(laptopEntry))
        assertEquals(loadedStudio, store.state.value.promptFor(studioEntry))
        assertNull(store.state.value.promptFailureFor(studioEntry))

        // Answer the approval on Studio.
        val choice = loadedStudio.inlineChoices.first { it.decision == AidenApprovalDecision.ALLOW }
        machine.answerGate = CompletableDeferred()
        store.answerApproval(studioEntry, choice)
        runCurrent()
        assertEquals(
            AidenInboxPromptCardState.Answering(choice.answered, asksApproval = true),
            store.state.value.promptEntries[studioKey]
        )
        assertEquals(1, store.state.value.needsYouCount)
        val approvalCall = machine.approvalAnswers.single()
        assertEquals(studioKey, approvalCall.key)
        assertEquals("run-1", approvalCall.runId)
        assertEquals("approval-1", approvalCall.approvalId)
        assertEquals(choice, approvalCall.choice)
        machine.answerGate!!.complete(Unit)
        runCurrent()
        assertEquals(
            AidenInboxPromptCardState.Answered(choice.answered, asksApproval = true),
            store.state.value.promptEntries[studioKey]
        )
        assertEquals(listOf(studioKey), machine.answeredKeys)
        assertEquals(
            listOf(studioKey to AidenPendingPromptSettlement.Approval("approval-1", AidenApprovalDecision.ALLOW)),
            machine.settlements
        )
        assertEquals(1, store.state.value.needsYouCount)

        // Answer a quick reply on the Laptop's SSE-loaded question.
        val reply = loadedLaptop.replies.first { it.answer == "Yes" }
        machine.answerGate = CompletableDeferred()
        store.answerQuestion(laptopEntry, reply)
        runCurrent()
        assertEquals(
            AidenInboxPromptCardState.Answering("Answered: Yes", asksApproval = false),
            store.state.value.promptEntries[laptopKey]
        )
        assertEquals(0, store.state.value.needsYouCount)
        val questionCall = machine.questionAnswers.single()
        assertEquals(laptopKey, questionCall.key)
        assertEquals("run-question", questionCall.runId)
        assertEquals("prompt-1", questionCall.promptId)
        assertEquals(reply, questionCall.reply)
        machine.answerGate!!.complete(Unit)
        runCurrent()
        assertEquals(
            AidenInboxPromptCardState.Answered("Answered: Yes", asksApproval = false),
            store.state.value.promptEntries[laptopKey]
        )
        assertEquals(0, store.state.value.needsYouCount)

        // A newer row version asks again: the answered version no longer suppresses the count.
        val newerStudio = studio.copy(
            chats = listOf(
                chat(
                    "approval_chat",
                    title = "Run tests",
                    updatedAt = ago(4),
                    rowState = "needs_approval",
                    revision = "rev_newer"
                )
            )
        )
        store.setHosts(listOf(newerStudio, laptop, offline))
        assertEquals(1, store.state.value.needsYouCount)
        val nextGate = machine.expectSnapshot()
        runCurrent()
        assertEquals(2, machine.snapshotKeys.count { it == studioKey })
        nextGate.complete(waitingPrompt("approval_chat", "approval-2", "New approval"))
        runCurrent()
        val reloaded = store.state.value.promptEntries[studioKey] as AidenInboxPromptCardState.Approval
        assertEquals("New approval", reloaded.headline)
        assertTrue(store.state.value.showsPromptCard(store.state.value.needsYou.first { it.id == "approval_chat" }))
        assertEquals(1, store.state.value.needsYouCount)
        store.stopReading()
        runCurrent()
    }

    @Test
    fun promptCardsStayPlainWhenTheHostHasNothingToAnswer() = runTest {
        val machine = PromptMachine(promptCopy)
        val studio = host(
            instanceId = "mac-studio",
            chats = listOf(chat("approval_chat", updatedAt = ago(5), rowState = "needs_approval"))
        )
        val store = AidenUnifiedInboxStore(
            scope = backgroundScope,
            promptSource = machine.source,
            now = { now }
        )
        val gate = machine.expectSnapshot()
        store.setHosts(listOf(studio))
        runCurrent()
        gate.complete(idlePrompt("approval_chat"))
        runCurrent()
        val entry = store.state.value.needsYou.single()
        assertFalse(store.state.value.showsPromptCard(entry))
        assertNull(store.state.value.promptFor(entry))
        assertEquals(1, store.state.value.needsYouCount)
        assertFalse(entry.showsMachineBadge)
        store.stopReading()
        runCurrent()
    }

    private fun runEvent(runId: String, kind: AidenRemoteRunEvent.Kind) = AidenRemoteRunEvent(
        streamId = runId,
        sequence = 1,
        timestamp = now,
        terminal = false,
        kind = kind
    )

    private fun runApproval(
        approvalId: String,
        summary: String,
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

    private fun question(promptId: String, text: String) = AidenRemoteRunQuestion(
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

    private fun waitingPrompt(chatId: String, approvalId: String, summary: String) = AidenCurrentRunPrompt(
        protocolVersion = 1,
        chatId = chatId,
        runId = "run-1",
        state = "needs_approval",
        approvals = listOf(runApproval(approvalId, summary)),
        questions = emptyList()
    )

    private fun idlePrompt(chatId: String) = AidenCurrentRunPrompt(
        protocolVersion = 1,
        chatId = chatId,
        runId = null,
        state = null,
        approvals = emptyList(),
        questions = emptyList()
    )

    @Test
    fun displayPillMappingAndAllFeedSectionsCombineActiveSectionsUnderMachineFilter() = runTest {
        assertEquals(AidenInboxDisplayPill.NEEDS_YOU, aidenInboxDisplayPill(AidenInboxSegment.NEEDS_YOU))
        assertEquals(AidenInboxDisplayPill.DONE, aidenInboxDisplayPill(AidenInboxSegment.DONE))
        assertEquals(AidenInboxDisplayPill.ALL, aidenInboxDisplayPill(AidenInboxSegment.RECENT))
        assertEquals(AidenInboxDisplayPill.ALL, aidenInboxDisplayPill(AidenInboxSegment.RUNNING))

        assertEquals(AidenInboxSegment.RECENT, aidenInboxSegmentForPill(AidenInboxDisplayPill.ALL))
        assertEquals(AidenInboxSegment.NEEDS_YOU, aidenInboxSegmentForPill(AidenInboxDisplayPill.NEEDS_YOU))
        assertEquals(AidenInboxSegment.DONE, aidenInboxSegmentForPill(AidenInboxDisplayPill.DONE))

        assertEquals(R.string.inbox_section_needs_you, aidenInboxSegmentLabelRes(AidenInboxSegment.NEEDS_YOU))
        assertEquals(R.string.unified_inbox_segment_running, aidenInboxSegmentLabelRes(AidenInboxSegment.RUNNING))
        assertEquals(R.string.unified_inbox_segment_recent, aidenInboxSegmentLabelRes(AidenInboxSegment.RECENT))
        assertEquals(R.string.unified_inbox_segment_done, aidenInboxSegmentLabelRes(AidenInboxSegment.DONE))

        val studio = host(
            instanceId = "mac-studio",
            machineName = "Studio Mac",
            chats = listOf(
                chat("studio_approval", updatedAt = ago(10), rowState = "needs_approval"),
                chat("studio_working", updatedAt = ago(4), rowState = "working"),
                chat("studio_pinned", updatedAt = ago(180), pinnedAt = ago(120)),
                chat("studio_update", updatedAt = ago(2), unread = true),
                chat("studio_earlier", updatedAt = ago(70)),
                chat("studio_done", updatedAt = ago(30), doneAt = ago(30), lastAssistantAt = ago(40))
            )
        )
        val laptop = host(
            instanceId = "macbook",
            machineName = "MacBook Pro",
            chats = listOf(
                chat("laptop_question", updatedAt = ago(3), rowState = "needs_input"),
                chat("laptop_update", updatedAt = ago(1), unread = true)
            )
        )
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })
        store.setHosts(listOf(studio, laptop))

        // Needs you pill shows only Needs you.
        assertEquals(
            listOf(AidenUnifiedInboxSectionKind.NEEDS_YOU),
            aidenInboxDisplaySections(store.state.value).map { it.kind }
        )

        // All pill combines Needs you, Running, Pinned, Updates, Earlier in priority order.
        store.setSegment(aidenInboxSegmentForPill(AidenInboxDisplayPill.ALL))
        val allSections = aidenInboxDisplaySections(store.state.value)
        assertEquals(
            listOf(
                AidenUnifiedInboxSectionKind.NEEDS_YOU,
                AidenUnifiedInboxSectionKind.RUNNING,
                AidenUnifiedInboxSectionKind.PINNED,
                AidenUnifiedInboxSectionKind.UPDATES,
                AidenUnifiedInboxSectionKind.EARLIER
            ),
            allSections.map { it.kind }
        )
        assertEquals(listOf("studio_approval", "laptop_question"), allSections[0].entries.map { it.id })
        assertEquals(listOf("studio_working"), allSections[1].entries.map { it.id })
        assertEquals(listOf("studio_pinned"), allSections[2].entries.map { it.id })
        assertEquals(listOf("laptop_update", "studio_update"), allSections[3].entries.map { it.id })
        assertEquals(listOf("studio_earlier"), allSections[4].entries.map { it.id })

        // Compact phone floating running accessory omits duplicate Running section in All.
        val allWithoutRunning = aidenInboxDisplaySections(store.state.value, includeRunningInAll = false)
        assertEquals(
            listOf(
                AidenUnifiedInboxSectionKind.NEEDS_YOU,
                AidenUnifiedInboxSectionKind.PINNED,
                AidenUnifiedInboxSectionKind.UPDATES,
                AidenUnifiedInboxSectionKind.EARLIER
            ),
            allWithoutRunning.map { it.kind }
        )
        assertTrue(allWithoutRunning.none { it.kind == AidenUnifiedInboxSectionKind.RUNNING })

        // Selecting a single machine filters every section under All.
        store.selectMachine("macbook")
        val laptopOnly = aidenInboxDisplaySections(store.state.value)
        assertEquals(
            listOf(AidenUnifiedInboxSectionKind.NEEDS_YOU, AidenUnifiedInboxSectionKind.UPDATES),
            laptopOnly.map { it.kind }
        )
        assertEquals(listOf("laptop_question"), laptopOnly[0].entries.map { it.id })
        assertEquals(listOf("laptop_update"), laptopOnly[1].entries.map { it.id })

        // Done pill shows only Done for the active machine filter.
        store.selectMachine(null)
        store.setSegment(aidenInboxSegmentForPill(AidenInboxDisplayPill.DONE))
        val doneSections = aidenInboxDisplaySections(store.state.value)
        assertEquals(listOf(AidenUnifiedInboxSectionKind.DONE), doneSections.map { it.kind })
        assertEquals(listOf("studio_done"), doneSections.single().entries.map { it.id })
    }

    @Test
    fun pendingLocalMutationsSurviveOtherHostRefreshesAndClearOnConfirmContradictOrExpiry() = runTest {
        var clock = now
        val doneChat = chat("chat_done", updatedAt = ago(10), unread = false, revision = "rev_done_1")
        val snoozeChat = chat("chat_snooze", updatedAt = ago(9), unread = false, revision = "rev_snooze_1")
        val readChat = chat("chat_read", updatedAt = ago(8), unread = true, revision = "rev_read_1")
        val deleteChat = chat("chat_delete", updatedAt = ago(7), unread = false, revision = "rev_delete_1")
        val studioBase = host(
            instanceId = "mac-studio",
            machineName = "Studio Mac",
            chats = listOf(doneChat, snoozeChat, readChat, deleteChat)
        ).copy(supportsReadState = true, supportsTriage = true)
        val laptopBase = host(
            instanceId = "macbook",
            machineName = "MacBook Pro",
            chats = listOf(chat("laptop_chat", updatedAt = ago(2), unread = true))
        ).copy(supportsReadState = true, supportsTriage = true)

        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { clock })
        store.setHosts(listOf(studioBase, laptopBase))
        store.setSegment(AidenInboxSegment.RECENT)

        val doneEntry = store.state.value.recent.first { it.id == "chat_done" }
        val snoozeEntry = store.state.value.recent.first { it.id == "chat_snooze" }
        val readEntry = store.state.value.recent.first { it.id == "chat_read" }
        val deleteEntry = store.state.value.recent.first { it.id == "chat_delete" }

        assertNotNull(store.toggleDone(doneEntry))
        assertNotNull(store.snooze(snoozeEntry, clock.plus(Duration.ofHours(2))))
        assertTrue(store.markRead(readEntry))
        assertTrue(store.deleteChat(deleteEntry))

        // Another host updates and passes Studio's stale pre-action snapshot into setHosts():
        // none of the pending local actions should flicker back.
        val laptopUpdated = laptopBase.copy(
            chats = laptopBase.chats + chat("laptop_new", updatedAt = ago(1), unread = true)
        )
        store.setHosts(listOf(studioBase, laptopUpdated))
        assertTrue("Done row stays in Done", store.state.value.done.any { it.id == "chat_done" })
        assertTrue("Done row stays out of Recent", store.state.value.recent.none { it.id == "chat_done" })
        assertTrue("Snoozed row stays hidden from Recent", store.state.value.recent.none { it.id == "chat_snooze" })
        assertFalse(
            "Marked-read row stays read",
            store.state.value.recent.first { it.id == "chat_read" }.chatSummary!!.unread
        )
        assertTrue(
            "Deleted row stays absent",
            store.state.value.hosts.first { it.instanceId == "mac-studio" }.chats.none { it.id == "chat_delete" }
        )

        // When Studio returns a newer server revision contradicting a pending mutation, server wins.
        val contradictedStudio = studioBase.copy(
            chats = listOf(
                doneChat.copy(revision = "rev_done_2", doneAt = null),
                snoozeChat.copy(snoozedUntil = clock.plus(Duration.ofHours(2)), triageRevision = 1),
                readChat.copy(unread = true, revision = "rev_read_2"),
                deleteChat
            )
        )
        store.setHosts(listOf(contradictedStudio, laptopUpdated))
        assertTrue("Newer server revision overrides pending Done", store.state.value.recent.any { it.id == "chat_done" })
        assertTrue("Confirmed Snooze stays hidden", store.state.value.recent.none { it.id == "chat_snooze" })
        assertTrue(
            "Newer server revision overrides pending Mark read",
            store.state.value.recent.first { it.id == "chat_read" }.chatSummary!!.unread
        )
        assertTrue(
            "Unconfirmed Delete still holds before expiry",
            store.state.value.hosts.first { it.instanceId == "mac-studio" }.chats.none { it.id == "chat_delete" }
        )

        // Advancing past the pending-mutation TTL expires unconfirmed local mutations so server truth shows.
        clock = clock.plus(AidenUnifiedInboxStore.DEFAULT_PENDING_MUTATION_TTL).plusSeconds(1)
        store.setHosts(listOf(contradictedStudio, laptopUpdated))
        assertTrue(
            "Expired unconfirmed Delete restores server row",
            store.state.value.hosts.first { it.instanceId == "mac-studio" }.chats.any { it.id == "chat_delete" }
        )
    }

    private class PromptMachine(private val copy: AidenInboxPromptCopy) {
        data class ApprovalAnswer(
            val key: AidenPendingPromptKey,
            val runId: String,
            val approvalId: String,
            val choice: AidenInboxApprovalChoice
        )

        data class QuestionAnswer(
            val key: AidenPendingPromptKey,
            val runId: String,
            val promptId: String,
            val reply: AidenInboxQuestionReply
        )

        val snapshotKeys = mutableListOf<AidenPendingPromptKey>()
        val eventKeys = mutableListOf<AidenPendingPromptKey>()
        val snapshotGates = ArrayDeque<CompletableDeferred<AidenCurrentRunPrompt>>()
        val eventFlows = mutableMapOf<AidenPendingPromptKey, Flow<AidenRemoteRunEvent>>()
        val approvalAnswers = mutableListOf<ApprovalAnswer>()
        val questionAnswers = mutableListOf<QuestionAnswer>()
        val answeredKeys = mutableListOf<AidenPendingPromptKey>()
        val settlements = mutableListOf<Pair<AidenPendingPromptKey, AidenPendingPromptSettlement>>()
        var access: (AidenPendingPromptKey) -> AidenInboxPromptAccess = { AidenInboxPromptAccess() }
        var answerGate: CompletableDeferred<Unit>? = null
        var failure: Exception? = null
        var snapshotHosts: Set<String> = setOf("mac-studio")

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
                    if (key.instanceId !in snapshotHosts) {
                        null
                    } else {
                        AidenPendingPromptSnapshot {
                            snapshotKeys += key
                            val gate = snapshotGates.removeFirstOrNull()
                                ?: throw IllegalStateException("unexpected snapshot for $key")
                            gate.await()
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
}
