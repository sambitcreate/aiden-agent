package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomeDigestDisplayLines
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomePlaceholderCycle
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomePrimaryActionMode
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomeRecentChat
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomeScreenState
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnActivity
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnCopy
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnPower
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnResolver
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnTone
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunningCopy
import sbtbiswas.AidenOnTheGo.features.shell.aidenConnectedActiveRuns
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeDigestDisplayLines
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomePrimaryActionMode
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeRecentChatDisplayRows
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeSeeAllRoutesToCatchUp
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeShowsSeeAll
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeSpriteContentDescription
import sbtbiswas.AidenOnTheGo.features.shell.aidenRunningSummary
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotNotificationKind
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineNotification
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineNotificationStatus
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigest
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestBuilder
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestCopy
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestStatus
import sbtbiswas.AidenOnTheGo.models.AidenHomeFeedEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import java.time.Instant
import java.time.ZoneId

class AidenHomeDigestAndRunOnTest {
    private val now: Instant = Instant.parse("2026-11-29T12:00:00Z")

    private fun ago(minutes: Long): Instant = now.minusSeconds(minutes * 60)

    private fun avatar(): AidenBotAvatarView = AidenBotAvatarView(
        semantic = AidenBotSemanticAvatar.Recipe(
            AidenBotAvatarRecipe(shape = AidenBotAvatarShape.ORB, color = AidenBotAvatarColor.ROSE)
        )
    )

    private fun bot(
        id: String,
        name: String = id.replaceFirstChar { it.uppercase() },
        state: AidenBotSessionState? = AidenBotSessionState.IDLE,
        issues: Int? = null,
        needsYou: Boolean = false,
        minutesAgo: Long = 30
    ): AidenBotSummary = AidenBotSummary(
        id = id,
        name = name,
        purpose = "",
        avatar = avatar(),
        health = AidenBotHealth.READY,
        sessionState = state,
        issueCount = issues,
        needsYou = needsYou,
        createdAt = ago(minutesAgo + 60),
        updatedAt = ago(minutesAgo),
        revision = "rev_$id"
    )

    private fun entries(
        vararg items: AidenBotSummary,
        instanceId: String = "studio",
        machineName: String = ""
    ): List<AidenHomeBotEntry> = items.map { AidenHomeBotEntry(instanceId, it, machineName) }

    private fun feedEntry(
        id: String,
        botId: String,
        kind: AidenBotNotificationKind = AidenBotNotificationKind.ROUTINE,
        status: AidenBotRoutineNotificationStatus? =
            if (kind == AidenBotNotificationKind.ROUTINE) AidenBotRoutineNotificationStatus.SUCCEEDED else null,
        name: String = "Morning brief",
        preview: String = "All quiet.",
        minutesAgo: Long = 5,
        instanceId: String = "studio"
    ): AidenHomeFeedEntry = AidenHomeFeedEntry(
        instanceId = instanceId,
        notification = AidenBotRoutineNotification(
            id = id,
            kind = kind,
            botId = botId,
            botName = botId.replaceFirstChar { it.uppercase() },
            routineId = if (kind == AidenBotNotificationKind.ROUTINE) "routine_$id" else null,
            routineName = name,
            status = if (kind == AidenBotNotificationKind.ROUTINE) status else null,
            finishedAt = ago(minutesAgo),
            preview = preview
        )
    )

    private fun machine(
        id: String,
        name: String = id.replaceFirstChar { it.uppercase() },
        online: Boolean = true,
        revoked: Boolean = false,
        keepAwake: Boolean = false,
        activeRuns: Int = 0,
        kind: AidenMachineKind = AidenMachineKind.IMAC,
        finish: AidenMachineFinish = AidenMachineFinish.BLUE
    ): AidenHomeMachineSummary = AidenHomeMachineSummary(
        instanceId = id,
        name = name,
        isOnline = online,
        isRevoked = revoked,
        keepAwakeActive = keepAwake,
        activeRuns = activeRuns,
        machineKind = kind,
        machineFinish = finish
    )

    // MARK: "From your Bots" digest

    @Test
    fun digestCapsAtThreeBotsAndOffersSeeAll() {
        val bots = entries(
            bot("ada"), bot("bea"), bot("cal"), bot("dot"), bot("eve")
        )
        val feed = listOf(
            feedEntry("r1", "ada", minutesAgo = 1),
            feedEntry("r2", "bea", minutesAgo = 2),
            feedEntry("r3", "cal", minutesAgo = 3),
            feedEntry("r4", "dot", minutesAgo = 4),
            feedEntry("r5", "eve", minutesAgo = 5)
        )

        val digest = AidenHomeDigest.make(bots = bots, feed = feed, now = now)

        assertEquals(listOf("ada", "bea", "cal"), digest.rows.map { it.botId })
        assertEquals(5, digest.total)
        assertTrue(digest.hasMore)
        assertEquals(3, digest.rows.size)
    }

    @Test
    fun threeOrFewerBotsNeedNoSeeAll() {
        val digest = AidenHomeDigest.make(
            bots = entries(bot("ada"), bot("bea")),
            feed = listOf(
                feedEntry("r1", "ada", minutesAgo = 1),
                feedEntry("r2", "bea", minutesAgo = 2)
            ),
            now = now
        )
        assertEquals(2, digest.rows.size)
        assertEquals(2, digest.total)
        assertFalse(digest.hasMore)
    }

    @Test
    fun digestPrioritizesNeedsYouThenFailedThenWorkingThenNewestNews() {
        val digest = AidenHomeDigest.make(
            bots = entries(
                bot("fresh", minutesAgo = 30),
                bot("busy", state = AidenBotSessionState.RUNNING, minutesAgo = 1),
                bot("broken", minutesAgo = 40),
                bot("stuck", issues = 2, minutesAgo = 300)
            ),
            feed = listOf(
                feedEntry("r1", "fresh", minutesAgo = 1),
                feedEntry("r2", "broken", status = AidenBotRoutineNotificationStatus.FAILED, name = "Nightly sync", preview = "The run failed.", minutesAgo = 240)
            ),
            now = now,
            limit = 4
        )

        assertEquals(listOf("stuck", "broken", "busy", "fresh"), digest.rows.map { it.botId })
        assertEquals(
            listOf(
                AidenHomeDigestStatus.NEEDS_YOU,
                AidenHomeDigestStatus.FAILED,
                AidenHomeDigestStatus.WORKING,
                AidenHomeDigestStatus.UPDATE
            ),
            digest.rows.map { it.statusKind }
        )
        assertEquals(1, digest.needsYouCount)

        val stuck = digest.rows[0]
        assertEquals("Needs you", stuck.statusLabel)
        assertEquals("2 things need you", stuck.summaryText)
        assertTrue(stuck.needsYou)
        assertFalse(stuck.unread)

        val broken = digest.rows[1]
        assertEquals("Failed", broken.statusLabel)
        assertEquals("Nightly sync · The run failed.", broken.summaryText)
        assertEquals("4h ago", broken.relativeTime)
        assertTrue(broken.unread)

        val busy = digest.rows[2]
        assertEquals("Working", busy.statusLabel)
        assertEquals("Working", busy.summaryText)
    }

    @Test
    fun needsYouAndFreshRoutineShowOnceAsNeedsYou() {
        val digest = AidenHomeDigest.make(
            bots = entries(bot("scout", issues = 1, minutesAgo = 30)),
            feed = listOf(
                feedEntry("r1", "scout", minutesAgo = 1),
                feedEntry(
                    "i1",
                    "scout",
                    kind = AidenBotNotificationKind.ISSUE,
                    name = "Approve the deploy",
                    preview = "",
                    minutesAgo = 10
                )
            ),
            now = now
        )

        assertEquals(1, digest.rows.size)
        assertEquals(AidenHomeDigestStatus.NEEDS_YOU, digest.rows[0].statusKind)
        assertEquals("Approve the deploy", digest.rows[0].summaryText)
        assertEquals("Needs you", digest.rows[0].statusLabel)
        assertTrue(digest.rows[0].needsYou)
        assertEquals("10m ago", digest.rows[0].relativeTime)
    }

    @Test
    fun resolvedIssueNoLongerHoldsItsBotAtNeedsYou() {
        val digest = AidenHomeDigest.make(
            bots = entries(bot("scout"), bot("ada")),
            feed = listOf(
                feedEntry(
                    "i1",
                    "scout",
                    kind = AidenBotNotificationKind.ISSUE,
                    name = "Approve the deploy",
                    preview = "",
                    minutesAgo = 5
                ),
                feedEntry("r1", "ada", minutesAgo = 1)
            ),
            now = now
        )
        assertFalse(digest.rows.any { it.statusKind == AidenHomeDigestStatus.NEEDS_YOU })
        assertFalse(digest.rows.any { it.summaryText == "Approve the deploy" })
        assertEquals(listOf("ada"), digest.rows.map { it.botId })
    }

    @Test
    fun issueTitleFromTheFeedIsNotReusedForAnotherReasonToNeedYou() {
        val digest = AidenHomeDigest.make(
            bots = entries(bot("scout", state = AidenBotSessionState.INTERRUPTED)),
            feed = listOf(
                feedEntry(
                    "i1",
                    "scout",
                    kind = AidenBotNotificationKind.ISSUE,
                    name = "Approve the deploy",
                    preview = "Old",
                    minutesAgo = 5
                )
            ),
            now = now
        )
        assertEquals(1, digest.rows.size)
        assertEquals(AidenHomeDigestStatus.NEEDS_YOU, digest.rows[0].statusKind)
        assertFalse(digest.rows[0].summaryText.contains("Approve the deploy"))
        assertEquals("Interrupted", digest.rows[0].summaryText)
    }

    @Test
    fun oldNewsMakesNoRowButWhatNeedsYouOrWorksStillShows() {
        val digest = AidenHomeDigest.make(
            bots = entries(
                bot("old"),
                bot("stuck", issues = 1, minutesAgo = 3000),
                bot("busy", state = AidenBotSessionState.RUNNING, minutesAgo = 30),
                bot("new")
            ),
            feed = listOf(
                feedEntry("o", "old", minutesAgo = 2 * 24 * 60),
                feedEntry("b", "busy", name = "Weekly sweep", minutesAgo = 2 * 24 * 60),
                feedEntry("n", "new", minutesAgo = 30)
            ),
            now = now,
            since = ago(24 * 60)
        )

        assertEquals(listOf("stuck", "busy", "new"), digest.rows.map { it.botId })
        val busy = digest.rows.first { it.botId == "busy" }
        assertEquals(AidenHomeDigestStatus.WORKING, busy.statusKind)
        assertEquals("Working", busy.summaryText)
    }

    @Test
    fun homeSaysTheBotsWorkedOnlyWhenARunFinishedAfterTheLastVisit() {
        val digest = AidenHomeDigest.make(
            bots = entries(bot("ada"), bot("bea"), bot("stuck", issues = 1, minutesAgo = 1)),
            feed = listOf(
                feedEntry("a", "ada", minutesAgo = 90),
                feedEntry("b", "bea", status = AidenBotRoutineNotificationStatus.FAILED, minutesAgo = 40)
            ),
            now = now
        )

        assertTrue(digest.hasNewSince(ago(60)))
        assertFalse(digest.hasNewSince(ago(30)))
        assertFalse(digest.hasNewSince(null))
        assertFalse(AidenHomeDigest.Empty.hasNewSince(ago(60)))
        val failed = digest.rows.first { it.botId == "bea" }
        assertEquals("Failed", failed.statusLabel)
        assertEquals("40m ago", failed.relativeTime)
    }

    @Test
    fun digestDropsUnlistedBotsAndSeparatesTheSameBotOnTwoMachines() {
        val dropped = AidenHomeDigest.make(
            bots = entries(bot("ada")),
            feed = listOf(
                feedEntry("r1", "gone", minutesAgo = 1),
                feedEntry("r2", "ada", minutesAgo = 1, instanceId = "laptop")
            ),
            now = now
        )
        assertTrue(dropped.rows.isEmpty())

        val digest = AidenHomeDigest.make(
            bots = entries(bot("ada"), instanceId = "studio") + entries(bot("ada"), instanceId = "laptop"),
            feed = listOf(
                feedEntry("r1", "ada", minutesAgo = 1, instanceId = "studio"),
                feedEntry("r2", "ada", minutesAgo = 2, instanceId = "laptop")
            ),
            now = now
        )
        assertEquals(listOf("studio", "laptop"), digest.rows.map { it.instanceId })
        assertEquals(2, digest.rows.map { it.id }.toSet().size)
        assertEquals(2, digest.total)
    }

    @Test
    fun digestUsesMachineNameAndReportsUnreadAndRelativeTime() {
        val digest = AidenHomeDigest.make(
            bots = entries(bot("ada"), machineName = "Fallback"),
            feed = listOf(feedEntry("r1", "ada", name = "Morning brief", preview = "All quiet.", minutesAgo = 10)),
            machines = listOf(machine("studio", name = "Studio Mac")),
            now = now,
            since = ago(10)
        )
        val row = digest.rows.single()
        assertEquals("Studio Mac", row.machineName)
        assertEquals("Morning brief · All quiet.", row.summaryText)
        assertEquals("10m ago", row.relativeTime)
        assertEquals("", row.statusLabel)
        assertFalse(row.unread)

        val unread = AidenHomeDigest.make(
            bots = entries(bot("ada")),
            feed = listOf(feedEntry("r1", "ada", minutesAgo = 10)),
            machines = listOf(machine("studio", name = "Studio Mac")),
            now = now,
            since = ago(20)
        )
        assertTrue(unread.rows.single().unread)
    }

    // MARK: Greeting, status copy, sprites, and starter suggestions

    @Test
    fun greetingFollowsTheTimeOfDayAndCleansTheName() {
        val utc = ZoneId.of("UTC")
        fun at(hour: Int): Instant = Instant.parse("2026-11-29T%02d:30:00Z".format(hour))
        assertEquals("Good morning", AidenHomeDigestBuilder.greeting(at(8), zone = utc))
        assertEquals("Good afternoon", AidenHomeDigestBuilder.greeting(at(13), zone = utc))
        assertEquals("Good evening", AidenHomeDigestBuilder.greeting(at(19), zone = utc))
        assertEquals("Hello", AidenHomeDigestBuilder.greeting(at(2), zone = utc))
        assertEquals("Good morning, Sam", AidenHomeDigestBuilder.greeting(at(8), "  Sam \n", utc))
        assertEquals("Good morning", AidenHomeDigestBuilder.greeting(at(8), "   ", utc))
        assertEquals("Ada", AidenHomeDigestBuilder.resolveName("Ada", "Sam"))
        assertEquals("Sam", AidenHomeDigestBuilder.resolveName(" ", "Sam"))
        assertNull(AidenHomeDigestBuilder.resolveName(null, null))
        assertNull(AidenHomeDigestBuilder.resolveName(null, "\n  "))
        assertEquals(
            AidenHomeDigestBuilder.MAX_NAME_LENGTH,
            AidenHomeDigestBuilder.cleanName("x".repeat(90))?.length
        )
    }

    @Test
    fun statusSubtitleMovesFromUnpairedToNeedsYouToConnectedToQuiet() {
        assertEquals(
            "No computers paired",
            AidenHomeDigestBuilder.statusSubtitle(emptyList())
        )
        val twoOnline = listOf(machine("studio"), machine("mini"))
        assertEquals("2 computers connected", AidenHomeDigestBuilder.statusSubtitle(twoOnline))
        assertEquals(
            "1 Bot needs you",
            AidenHomeDigestBuilder.statusSubtitle(twoOnline, needsYouBots = 1)
        )
        assertEquals(
            "2 Bots need you",
            AidenHomeDigestBuilder.statusSubtitle(twoOnline, needsYouBots = 2)
        )
        assertEquals(
            "1 chat needs you",
            AidenHomeDigestBuilder.statusSubtitle(twoOnline, waitingChats = 1)
        )
        assertEquals(
            "2 chats need you",
            AidenHomeDigestBuilder.statusSubtitle(twoOnline, waitingChats = 2)
        )
        assertEquals("1 computer connected", AidenHomeDigestBuilder.statusSubtitle(listOf(machine("studio"))))
        assertEquals(
            "All quiet",
            AidenHomeDigestBuilder.statusSubtitle(listOf(machine("studio", online = false)))
        )
        assertEquals(
            "All quiet",
            AidenHomeDigestBuilder.statusSubtitle(listOf(machine("revoked", revoked = true)))
        )
        assertEquals(
            "2 calls wait",
            AidenHomeDigestBuilder.needsYouDetail(waitingChats = 2, botNeedsYou = 1, copy = AidenHomeDigestCopy(chatNeedsYouManyFormat = "%1\$d calls wait"))
        )
        assertEquals(
            "1 Bot needs you",
            AidenHomeDigestBuilder.needsYouDetail(waitingChats = 0, botNeedsYou = 1)
        )
        assertEquals("", AidenHomeDigestBuilder.needsYouDetail(0, 0))
        assertEquals(
            "1 thing needs you",
            AidenHomeDigestBuilder.attentionReason(bot("scout", issues = 1))
        )
    }

    @Test
    fun starterSuggestionsAreStableAndWrap() {
        val copy = AidenHomeDigestCopy()
        val suggestions = AidenHomeDigestBuilder.starterSuggestions(copy)
        assertEquals(4, suggestions.size)
        assertEquals("Ask anything…", suggestions.first())
        assertEquals("Ask anything…", AidenHomeDigestBuilder.starterAt(0))
        assertEquals("Start a task…", AidenHomeDigestBuilder.starterAt(3))
        assertEquals("Let’s build…", AidenHomeDigestBuilder.starterAt(-1))
    }

    @Test
    fun spritesPutNeedsYouFirstThenWorkThenRecent() {
        val sprites = AidenHomeDigestBuilder.sprites(
            entries(
                bot("old", minutesAgo = 300),
                bot("recent", minutesAgo = 1),
                bot("busy", state = AidenBotSessionState.RUNNING, minutesAgo = 200),
                bot("stuck", state = AidenBotSessionState.INTERRUPTED, minutesAgo = 400)
            )
        )
        assertEquals(listOf("stuck", "busy", "recent"), sprites.map { it.bot.id })
    }

    @Test
    fun buildHomeCombinesGreetingStatusDigestAndSuggestions() {
        val machines = listOf(machine("studio", name = "Studio Mac"), machine("mini", name = "Mini"))
        val bots = entries(
            bot("ada", issues = 1, minutesAgo = 30),
            instanceId = "studio",
            machineName = "Studio Mac"
        )
        val feed = listOf(
            feedEntry(
                "i1",
                "ada",
                kind = AidenBotNotificationKind.ISSUE,
                name = "Approve the deploy",
                preview = "",
                minutesAgo = 5
            )
        )
        val content = AidenHomeDigestBuilder.buildHome(
            machines = machines,
            bots = bots,
            feed = feed,
            now = now,
            name = "Sam",
            lastVisit = ago(60),
            zone = ZoneId.of("UTC")
        )
        assertEquals("Good afternoon, Sam", content.greeting)
        assertEquals("1 Bot needs you", content.statusSubtitle)
        assertEquals(1, content.digest.rows.size)
        assertEquals("Approve the deploy", content.digest.rows.single().summaryText)
        assertEquals(4, content.starterSuggestions.size)
        assertFalse(content.workedWhileAway)

        val news = AidenHomeDigestBuilder.buildHome(
            machines = machines,
            bots = entries(bot("ada")),
            feed = listOf(feedEntry("r1", "ada", minutesAgo = 10)),
            now = now,
            name = null,
            lastVisit = ago(60),
            zone = ZoneId.of("UTC")
        )
        assertEquals("2 computers connected", news.statusSubtitle)
        assertTrue(news.workedWhileAway)
    }

    @Test
    fun relativeTimeUsesCalmShortBoundaries() {
        val copy = AidenHomeDigestCopy()
        assertEquals("just now", AidenHomeDigestBuilder.relativeTime(now.minusSeconds(59), now, copy))
        assertEquals("1m ago", AidenHomeDigestBuilder.relativeTime(now.minusSeconds(60), now, copy))
        assertEquals("59m ago", AidenHomeDigestBuilder.relativeTime(now.minusSeconds(59 * 60), now, copy))
        assertEquals("1h ago", AidenHomeDigestBuilder.relativeTime(now.minusSeconds(60 * 60), now, copy))
        assertEquals("1d ago", AidenHomeDigestBuilder.relativeTime(now.minusSeconds(24 * 60 * 60), now, copy))
    }

    // MARK: Home recent chats and machine badges

    @Test
    fun homeScreenStateDefaultsRecentChatsEmptyAndMachineBadgesByPairedCount() {
        val empty = AidenHomeScreenState()
        assertTrue(empty.recentChats.isEmpty())
        assertFalse(empty.showsMachineBadges)

        val single = AidenHomeScreenState(machines = listOf(machine("studio")))
        assertTrue(single.recentChats.isEmpty())
        assertFalse(single.showsMachineBadges)

        val multi = AidenHomeScreenState(machines = listOf(machine("studio"), machine("mini")))
        assertTrue(multi.showsMachineBadges)
    }

    @Test
    fun homeRecentChatsCarryActivityAndCapAtFiveForDisplay() {
        val chats = (1..7).map { index ->
            AidenHomeRecentChat(
                instanceId = "studio",
                chatId = "chat-$index",
                title = "Chat $index",
                subtitle = "Workspace $index",
                workspaceName = "alpha",
                machineName = "Studio Mac",
                updatedAt = ago(index.toLong()),
                needsYou = index == 1,
                isRunning = index == 2
            )
        }

        val rows = aidenHomeRecentChatDisplayRows(chats)
        assertEquals(5, rows.size)
        assertEquals(
            listOf("chat-1", "chat-2", "chat-3", "chat-4", "chat-5"),
            rows.map { it.chatId }
        )
        assertTrue(rows[0].needsYou)
        assertFalse(rows[0].isRunning)
        assertTrue(rows[1].isRunning)
        assertEquals("alpha", rows[0].workspaceName)
        assertEquals("Studio Mac", rows[0].machineName)
        assertEquals(ago(1), rows[0].updatedAt)
        assertEquals(chats, AidenHomeScreenState(recentChats = chats).recentChats)
        assertTrue(aidenHomeRecentChatDisplayRows(emptyList()).isEmpty())
    }

    // MARK: Run-On default selection and rows

    @Test
    fun defaultRunOnSelectionHonorsRememberedComputerThenOnlineThenPaired() {
        val studio = machine("studio", online = true)
        val laptop = machine("laptop", online = false)
        val revoked = machine("revoked", online = true, revoked = true)
        val mini = machine("mini", online = true)

        assertEquals("laptop", AidenRunOnResolver.defaultSelection(listOf(studio, laptop, revoked, mini), "laptop"))
        assertEquals("studio", AidenRunOnResolver.defaultSelection(listOf(studio, laptop, revoked, mini), "revoked"))
        assertEquals("studio", AidenRunOnResolver.defaultSelection(listOf(studio, laptop, revoked, mini), null))
        assertEquals("laptop", AidenRunOnResolver.defaultSelection(listOf(laptop, revoked), null))
        assertEquals("studio", AidenRunOnResolver.defaultSelection(listOf(studio, mini), "missing"))
        assertNull(AidenRunOnResolver.defaultSelection(listOf(revoked), null))
        assertNull(AidenRunOnResolver.defaultSelection(emptyList(), "studio"))
    }

    @Test
    fun runOnRowsDescribePowerKeepAwakeAndDestination() {
        val machines = listOf(
            machine("studio", name = "Studio Mac", online = true),
            machine("laptop", name = "Laptop", online = true, keepAwake = true, kind = AidenMachineKind.MACBOOK),
            machine("mini", name = "Mini", online = true),
            machine("offline", name = "Offline Mac", online = false),
            machine("revoked", name = "Revoked Mac", online = true, revoked = true),
            machine("linux", name = "Build Server", online = true, kind = AidenMachineKind.LINUX_WORKSTATION)
        )
        val activity = mapOf(
            "studio" to AidenRunOnActivity(runningBots = 3),
            "laptop" to AidenRunOnActivity(runningBots = 1, runningChats = 2),
            "linux" to AidenRunOnActivity(runningBots = 1)
        )
        val rows = AidenRunOnResolver.computers(
            machines = machines,
            selectedId = "studio",
            activity = activity,
            lastConnectedAt = mapOf("offline" to ago(120)),
            now = now
        )

        assertEquals(
            listOf(
                "Studio Mac",
                "Laptop",
                "Mini",
                "Offline Mac",
                "Revoked Mac",
                "Build Server"
            ),
            rows.map { it.name }
        )
        assertEquals(
            listOf(
                "Online · 3 Bots running",
                "Online · 1 Bot, 2 chats running",
                "Online",
                "Offline · last seen 2h ago",
                "Access revoked",
                "Linux · Online · 1 Bot running"
            ),
            rows.map { it.status }
        )
        assertEquals(
            listOf(
                AidenRunOnTone.SUCCESS,
                AidenRunOnTone.SUCCESS,
                AidenRunOnTone.SUCCESS,
                AidenRunOnTone.NEUTRAL,
                AidenRunOnTone.DANGER,
                AidenRunOnTone.SUCCESS
            ),
            rows.map { it.tone }
        )
        assertEquals(listOf("studio"), rows.filter { it.isSelected }.map { it.id })
        assertTrue(rows[0].canBeChosen)
        assertTrue(rows[3].canBeChosen)
        assertFalse(rows[4].canBeChosen)
        assertTrue(rows[1].keepAwakeActive)
        assertFalse(rows[0].keepAwakeActive)
        assertEquals(AidenMachineKind.MACBOOK, rows[1].kind)
        assertEquals("Laptop, Online · 1 Bot, 2 chats running", rows[1].accessibilityLabel)
        assertEquals("Studio Mac, Online · 3 Bots running", rows[0].accessibilityLabel)

        val filtered = AidenRunOnResolver.computers(
            machines = machines,
            selectedId = null,
            excluding = setOf("mini", "linux")
        )
        assertEquals("studio", filtered.first { it.isSelected }.id)
        assertFalse(filtered.any { it.id == "mini" || it.id == "linux" })
    }

    @Test
    fun runOnRunningAndPowerCopyMatchIosWording() {
        val copy = AidenRunOnCopy()
        assertNull(AidenRunOnResolver.running(AidenRunOnActivity(runningBots = null, runningChats = 0), copy))
        assertNull(AidenRunOnResolver.running(AidenRunOnActivity(runningBots = 0, runningChats = 0), copy))
        assertEquals("1 Bot running", AidenRunOnResolver.running(AidenRunOnActivity(runningBots = 1), copy))
        assertEquals("3 Bots running", AidenRunOnResolver.running(AidenRunOnActivity(runningBots = 3), copy))
        assertEquals("1 chat running", AidenRunOnResolver.running(AidenRunOnActivity(runningBots = null, runningChats = 1), copy))
        assertEquals("4 chats running", AidenRunOnResolver.running(AidenRunOnActivity(runningBots = 0, runningChats = 4), copy))
        assertEquals(
            "2 Bots, 1 chat running",
            AidenRunOnResolver.running(AidenRunOnActivity(runningBots = 2, runningChats = 1), copy)
        )
        assertEquals("Connecting…", AidenRunOnResolver.status(AidenRunOnPower.CONNECTING, copy = copy))
        assertEquals("Needs pairing", AidenRunOnResolver.status(AidenRunOnPower.NEEDS_PAIRING, copy = copy))
        assertEquals("Offline", AidenRunOnResolver.status(AidenRunOnPower.OFFLINE, copy = copy))
        assertEquals(
            AidenRunOnPower.REVOKED,
            AidenRunOnResolver.powerOf(machine("gone", revoked = true))
        )
        assertEquals(AidenRunOnPower.ONLINE, AidenRunOnResolver.powerOf(machine("up")))
        assertEquals(AidenRunOnPower.OFFLINE, AidenRunOnResolver.powerOf(machine("down", online = false)))
    }

    // MARK: Running accessory aggregation

    @Test
    fun runningAccessoryAggregatesOneOrManyActiveRuns() {
        val copy = AidenRunningCopy()
        val empty = aidenRunningSummary(emptyList(), copy)
        assertEquals(0, empty.count)
        assertEquals("", empty.countLabel)
        assertNull(empty.primary)
        assertEquals(0, empty.othersCount)
        assertEquals("", empty.accessibilityLabel)

        val run = AidenHomeActiveRunItem(
            instanceId = "studio",
            machineName = "Studio Mac",
            chatId = "chat_1",
            title = "Fix tests",
            statusText = "Working",
            isBot = false
        )
        val one = aidenRunningSummary(listOf(run), copy)
        assertEquals(1, one.count)
        assertEquals("1 running", one.countLabel)
        assertEquals("Fix tests", one.title)
        assertEquals(0, one.othersCount)
        assertEquals("Running: Fix tests", one.accessibilityLabel)

        val more = listOf(
            run,
            run.copy(chatId = "chat_2", title = "Review PR"),
            run.copy(chatId = "chat_3", title = "Draft reply", instanceId = "mini", machineName = "Mini")
        )
        val many = aidenRunningSummary(more, copy)
        assertEquals(3, many.count)
        assertEquals("3 running", many.countLabel)
        assertEquals("Fix tests", many.title)
        assertEquals(2, many.othersCount)
        assertEquals("Running: Fix tests, and 2 more", many.accessibilityLabel)

        val fallback = aidenRunningSummary(listOf(run.copy(title = "", machineName = "Studio Mac")), copy)
        assertEquals("Studio Mac", fallback.title)
    }

    @Test
    fun connectedActiveRunsLeaveOutOfflineAndRevokedComputers() {
        val runs = listOf(
            AidenHomeActiveRunItem("studio", "Studio Mac", "chat_1", "Fix tests", "Working", false),
            AidenHomeActiveRunItem("laptop", "Laptop", "chat_2", "Review PR", "Working", false),
            AidenHomeActiveRunItem("revoked", "Revoked Mac", "chat_3", "Draft", "Working", false),
            AidenHomeActiveRunItem("studio", "Studio Mac", "bot_1", "Scout", "Working", true, "bot_1")
        )
        val machines = listOf(
            machine("studio", name = "Studio Mac", online = true),
            machine("laptop", name = "Laptop", online = false),
            machine("revoked", name = "Revoked Mac", online = true, revoked = true)
        )

        val visible = aidenConnectedActiveRuns(runs, machines)
        assertEquals(listOf("chat_1", "bot_1"), visible.map { it.chatId })
        assertTrue(aidenConnectedActiveRuns(runs, emptyList()).isEmpty())
    }

    // MARK: Calm Home layout, digest splitting, and cycling composer

    @Test
    fun homeDigestDisplayLinesSplitsRoutineTitleAndPreview() {
        assertEquals(
            AidenHomeDigestDisplayLines(headline = "Nightly sync", preview = "The run failed."),
            aidenHomeDigestDisplayLines("Nightly sync · The run failed.")
        )
        assertEquals(
            AidenHomeDigestDisplayLines(headline = "Approve the deploy", preview = ""),
            aidenHomeDigestDisplayLines("Approve the deploy")
        )
        assertEquals(
            AidenHomeDigestDisplayLines(headline = "Morning brief", preview = "All quiet · 2 checks passed"),
            aidenHomeDigestDisplayLines("Morning brief · All quiet · 2 checks passed")
        )
        assertEquals(
            AidenHomeDigestDisplayLines(headline = "", preview = ""),
            aidenHomeDigestDisplayLines("   ")
        )
    }

    @Test
    fun homePlaceholderCycleAdvancesWrapsAndPausesForFocusTextOrReduceMotion() {
        val prompts = listOf("Ask anything…", "Let’s build…", "Plan something…", "Start a task…")
        assertTrue(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = prompts.size,
                isFocused = false,
                text = "",
                reduceMotion = false
            )
        )
        assertFalse(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = prompts.size,
                isFocused = true,
                text = "",
                reduceMotion = false
            )
        )
        assertFalse(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = prompts.size,
                isFocused = false,
                text = "hello",
                reduceMotion = false
            )
        )
        assertFalse(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = prompts.size,
                isFocused = false,
                text = "",
                reduceMotion = true
            )
        )
        assertFalse(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = 1,
                isFocused = false,
                text = "",
                reduceMotion = false
            )
        )

        assertEquals(1, AidenHomePlaceholderCycle.nextIndex(0, prompts.size))
        assertEquals(2, AidenHomePlaceholderCycle.nextIndex(1, prompts.size))
        assertEquals(3, AidenHomePlaceholderCycle.nextIndex(2, prompts.size))
        assertEquals(0, AidenHomePlaceholderCycle.nextIndex(3, prompts.size))
        assertEquals(0, AidenHomePlaceholderCycle.nextIndex(0, 0))
        assertEquals("Ask anything…", AidenHomePlaceholderCycle.promptAt(prompts, 0))
        assertEquals("Plan something…", AidenHomePlaceholderCycle.promptAt(prompts, 2))
        assertEquals("Start a task…", AidenHomePlaceholderCycle.promptAt(prompts, -1))
        assertEquals("Fallback", AidenHomePlaceholderCycle.promptAt(emptyList(), 0, fallback = "Fallback"))
    }

    @Test
    fun homePrimaryActionModeSwitchesBetweenLiveVoiceSendAndDisabled() {
        assertEquals(
            AidenHomePrimaryActionMode.LIVE_VOICE,
            aidenHomePrimaryActionMode(
                text = "",
                canSend = false,
                liveVoiceAvailable = true,
                hasLiveVoiceHandler = true
            )
        )
        assertEquals(
            AidenHomePrimaryActionMode.DISABLED_SEND,
            aidenHomePrimaryActionMode(
                text = "   ",
                canSend = false,
                liveVoiceAvailable = true,
                hasLiveVoiceHandler = false
            )
        )
        assertEquals(
            AidenHomePrimaryActionMode.DISABLED_SEND,
            aidenHomePrimaryActionMode(
                text = "",
                canSend = false,
                liveVoiceAvailable = false,
                hasLiveVoiceHandler = true
            )
        )
        assertEquals(
            AidenHomePrimaryActionMode.SEND,
            aidenHomePrimaryActionMode(
                text = "Deploy staging",
                canSend = true,
                liveVoiceAvailable = true,
                hasLiveVoiceHandler = true
            )
        )
        assertEquals(
            AidenHomePrimaryActionMode.DISABLED_SEND,
            aidenHomePrimaryActionMode(
                text = "Deploy staging",
                canSend = false,
                liveVoiceAvailable = true,
                hasLiveVoiceHandler = true
            )
        )
    }

    @Test
    fun homeSeeAllRoutesToCatchUpOnlyWhenItemsWait() {
        assertFalse(aidenHomeSeeAllRoutesToCatchUp(0))
        assertTrue(aidenHomeSeeAllRoutesToCatchUp(1))
        assertTrue(aidenHomeSeeAllRoutesToCatchUp(6))
    }

    @Test
    fun homeSeeAllShowsOnlyWhenDigestHasMoreOrItemsWait() {
        assertFalse(aidenHomeShowsSeeAll(hasMore = false, needsYouTotal = 0))
        assertTrue(aidenHomeShowsSeeAll(hasMore = true, needsYouTotal = 0))
        assertTrue(aidenHomeShowsSeeAll(hasMore = false, needsYouTotal = 1))
        assertTrue(aidenHomeShowsSeeAll(hasMore = true, needsYouTotal = 3))
    }

    @Test
    fun homeSpriteContentDescriptionIncludesOfflineWorkingAndAttentionStatus() {
        assertEquals(
            "Scout",
            aidenHomeSpriteContentDescription(
                bot = bot("scout", state = AidenBotSessionState.IDLE),
                online = true,
                offlineLabel = "Offline"
            )
        )
        assertEquals(
            "Scout, Offline",
            aidenHomeSpriteContentDescription(
                bot = bot("scout", state = AidenBotSessionState.RUNNING),
                online = false,
                offlineLabel = "Offline"
            )
        )
        assertEquals(
            "Triage, Working",
            aidenHomeSpriteContentDescription(
                bot = bot("triage", state = AidenBotSessionState.RUNNING),
                online = true,
                offlineLabel = "Offline"
            )
        )
        assertEquals(
            "Briefing, Waiting for you",
            aidenHomeSpriteContentDescription(
                bot = bot("briefing", needsYou = true),
                online = true,
                offlineLabel = "Offline"
            )
        )
        assertEquals(
            "Scout, 2 things need you",
            aidenHomeSpriteContentDescription(
                bot = bot("scout", issues = 2),
                online = true,
                offlineLabel = "Offline"
            )
        )
        assertEquals(
            "Scout, Interrupted",
            aidenHomeSpriteContentDescription(
                bot = bot("scout", state = AidenBotSessionState.INTERRUPTED),
                online = true,
                offlineLabel = "Offline"
            )
        )
    }
}
