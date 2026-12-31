package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.bots.AIDEN_BOT_DONE_WINDOW_MILLIS
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCapabilityAccess
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCharacter
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotGlanceAction
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchCopy
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchFlow
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchStep
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHomeRow
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotIntroCopy
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotMemoryStatus
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotProfileGlance
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotTileStatus
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotChatStatus
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotMemoryLine
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotMemoryRowLabel
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotRelativeAgo
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotStatusSummary
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotSummaryFromDetail
import sbtbiswas.AidenOnTheGo.features.bots.lastActiveAtLeast
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotCapabilityIcon
import sbtbiswas.AidenOnTheGo.features.bots.tileStatus
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotMachineSpend
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotSection
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotSpend
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHeatmapDay
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHostPhase
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHostReading
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageOverview
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageWindow
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageAvailableMonths
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageBotShare
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageBotSpendingOffered
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageChooseWindow
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageCompactTokenCount
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageDayCount
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageFormattedCost
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageHeatmapDays
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageHeatmapWeeks
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageHeroFooter
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageIsCurrentMonth
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageMonthLabel
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageMonthTotals
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageShowsCost
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageSpokenDay
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageSummaryIsCurrentMonth
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageWindowPhrase
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessMode
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessView
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotCapabilityCatalog
import sbtbiswas.AidenOnTheGo.models.AidenBotCapabilityOption
import sbtbiswas.AidenOnTheGo.models.AidenBotCustomSelection
import sbtbiswas.AidenOnTheGo.models.AidenBotDetail
import sbtbiswas.AidenOnTheGo.models.AidenBotFileScopeKind
import sbtbiswas.AidenOnTheGo.models.AidenBotFileScopeOption
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotLastTurnEnd
import sbtbiswas.AidenOnTheGo.models.AidenBotList
import sbtbiswas.AidenOnTheGo.models.AidenBotMemory
import sbtbiswas.AidenOnTheGo.models.AidenBotMemoryEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotMemoryStore
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineSchedule
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSpendRow
import sbtbiswas.AidenOnTheGo.models.AidenBotSpendingList
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationActivityState
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationItem
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.models.AidenUsageDay
import sbtbiswas.AidenOnTheGo.models.AidenUsageModel
import sbtbiswas.AidenOnTheGo.models.AidenUsageSummary
import sbtbiswas.AidenOnTheGo.models.AidenUsageTokens
import sbtbiswas.AidenOnTheGo.models.AidenUsageTotals
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope
import java.time.Instant
import java.time.YearMonth
import java.time.ZoneId
import java.util.Locale

/** Revision 71: calendar month usage, spend by Bot, Bot status chips and saved-memory text. */
class AidenRev71UsageAndBotsTest {
    private val now = Instant.parse("2026-11-29T12:00:00Z")
    private val english = Locale.US
    private val avatar = AidenBotAvatarView(semantic = AidenBotSemanticAvatar.Recipe(AidenBotCharacter.DEFAULT))

    private fun tokens(
        total: Int,
        input: Int = total,
        output: Int = 0,
        cacheRead: Int = 0,
        reasoning: Int = 0
    ) = AidenUsageTokens(
        input = input,
        output = output,
        cacheRead = cacheRead,
        cacheWrite = 0,
        cacheWrite1h = null,
        reasoning = reasoning,
        total = total
    )

    private fun summary(
        range: String = "month",
        start: String = "2026-11-01",
        end: String = "2026-11-12",
        requests: Int = 3,
        cost: Double = 0.0,
        unpriced: Int = 0,
        days: Map<String, Int> = mapOf("2026-11-12" to 400),
        models: List<AidenUsageModel> = emptyList()
    ) = AidenUsageSummary(
        range = range,
        startDate = start,
        endDate = end,
        totals = AidenUsageTotals(
            requests = requests,
            completedRequests = requests,
            failedRequests = 0,
            cancelledRequests = 0,
            reportedTokenRequests = requests,
            unmeteredRequests = 0,
            localRequests = 0,
            costedRequests = requests,
            unpricedHostedRequests = unpriced,
            hostedCostUsd = cost,
            activeDays = days.size,
            currentStreak = 1,
            longestStreak = 1,
            tokens = tokens(days.values.sum())
        ),
        days = days.toSortedMap().map { (date, total) ->
            AidenUsageDay(
                date = date,
                requests = 1,
                reportedTokenRequests = 1,
                unmeteredRequests = 0,
                tokens = tokens(total),
                hostedCostUsd = 0.0
            )
        },
        models = models
    )

    private fun usageModel(
        providerId: String = "openai",
        providerLabel: String = "OpenAI",
        modelId: String = "gpt-5",
        modelLabel: String = "GPT-5",
        local: Boolean = false,
        requests: Int = 2
    ) = AidenUsageModel(
        providerId = providerId,
        providerLabel = providerLabel,
        modelId = modelId,
        modelLabel = modelLabel,
        local = local,
        requests = requests,
        reportedTokenRequests = requests,
        unmeteredRequests = 0,
        tokens = tokens(100),
        hostedCostUsd = 0.0
    )

    private fun reading(
        id: String = "studio",
        name: String = "Studio",
        summary: AidenUsageSummary? = null,
        phase: AidenUsageHostPhase = AidenUsageHostPhase.ANSWERED
    ) = AidenUsageHostReading(instanceId = id, name = name, phase = phase, summary = summary)

    private fun bot(
        id: String = "bot_1",
        name: String = "Scout",
        purpose: String = "",
        sessionState: AidenBotSessionState? = AidenBotSessionState.IDLE,
        paused: Boolean = false,
        needsYou: Boolean = false,
        lastActiveAt: Instant? = null,
        lastTurnEnd: AidenBotLastTurnEnd? = null,
        updated: Instant = now
    ) = AidenBotSummary(
        id = id,
        name = name,
        purpose = purpose,
        avatar = avatar,
        health = AidenBotHealth.READY,
        sessionState = sessionState,
        paused = paused,
        createdAt = now.minusSeconds(86_400),
        updatedAt = updated,
        revision = "r1",
        needsYou = needsYou,
        lastActiveAt = lastActiveAt,
        lastTurnEnd = lastTurnEnd
    )

    private fun chat(
        botId: String = "bot_1",
        state: AidenBotConversationActivityState = AidenBotConversationActivityState.IDLE,
        updated: Instant = now
    ) = AidenBotConversationItem(
        chatId = "chat_1",
        botId = botId,
        title = "",
        preview = null,
        activityState = state,
        canRespondToApproval = false,
        createdAt = now.minusSeconds(86_400),
        updatedAt = updated,
        revision = "r1"
    )

    private fun spend(
        botId: String,
        name: String,
        usd: Double,
        limit: Double? = null,
        periodStart: Instant = Instant.parse("2026-11-01T00:00:00Z")
    ) = AidenUsageBotSpend(
        botId = botId,
        name = name,
        avatar = AidenBotSemanticAvatar.Recipe(AidenBotAvatarRecipe(shape = AidenBotAvatarShape.HEX, color = AidenBotAvatarColor.MINT)),
        spentUsd = usd,
        limitUsd = limit,
        periodStart = periodStart
    )

    private fun spending(vararg rows: AidenBotSpendRow, periodStart: Instant? = Instant.parse("2026-11-01T00:00:00Z")) =
        AidenBotSpendingList(periodStart = periodStart, bots = rows.toList())

    private fun spendRow(
        botId: String,
        usd: Double,
        limit: Double? = null,
        start: String = "2026-11-01T00:00:00Z",
        end: String = "2026-12-01T00:00:00Z"
    ) = AidenBotSpendRow(
        botId = botId,
        spentUsd = usd,
        periodStart = Instant.parse(start),
        periodEnd = Instant.parse(end),
        limitUsd = limit
    )

    private fun memory(user: List<String> = emptyList(), notes: List<String> = emptyList(), readable: Boolean = true): AidenBotMemory {
        fun entries(texts: List<String>, start: Int) = texts.mapIndexed { index, text ->
            AidenBotMemoryEntry("%016x".format(start + index), text)
        }
        val userEntries = entries(user, 1)
        val noteEntries = entries(notes, 100)
        fun store(list: List<AidenBotMemoryEntry>) = AidenBotMemoryStore(
            entries = list,
            usedChars = list.sumOf { it.text.length },
            limitChars = 2_000,
            overBudget = false
        )
        return AidenBotMemory(
            botId = "bot_1",
            revision = "00000000000000aa",
            readable = readable,
            memory = store(noteEntries),
            user = store(userEntries),
            updatedAt = null
        )
    }

    private fun catalog(): AidenBotCapabilityCatalog = AidenBotCapabilityCatalog(
        revision = "cat_1",
        providers = emptyList(),
        fileScopes = listOf(
            AidenBotFileScopeOption("scope.full_mac", "Full Mac", available = true, kind = AidenBotFileScopeKind.FULL_MAC),
            AidenBotFileScopeOption("scope.documents", "Documents", available = false, kind = AidenBotFileScopeKind.APPROVED_LOCATION)
        ),
        shellAvailable = true,
        connections = listOf(
            AidenBotCapabilityOption("connection.calendar", "Calendar", available = true),
            AidenBotCapabilityOption("connection.drive", "Drive", available = false)
        ),
        skills = listOf(AidenBotCapabilityOption("skill.research", "Research brief", available = true)),
        otherCapabilities = listOf(AidenBotCapabilityOption("capability.web", "Web", available = true)),
        skillsEnabled = true
    )

    private fun fullAccess() = AidenBotAccessView(
        botId = "bot_1",
        accessMode = AidenBotAccessMode.FULL,
        revision = "r1",
        policyEpoch = "p1",
        summary = "Full access"
    )

    private fun installation(
        capabilities: List<AidenRemoteCapability> = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.BOT_READ)
    ) = AidenInstallation(
        instanceId = "inst_1",
        deviceId = "dev_1",
        name = "Studio",
        endpoint = "https://aiden.test/api/aiden/v1",
        serverSpkiSha256 = "sha256/test",
        deviceCapabilities = capabilities,
        serverCapabilities = capabilities,
        createdAt = now
    )

    private fun server(host: AidenServerHost? = AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.DESKTOP)) = AidenServer(
        instanceId = "inst_1",
        name = "Studio",
        capabilities = listOf(AidenRemoteCapability.SERVER_READ, AidenRemoteCapability.BOT_READ),
        host = host
    )

    // MARK: The span

    @Test
    fun usageWindowPicksMonthOnlyWhenEveryKnownComputerSupportsIt() {
        assertEquals(AidenUsageWindow.MONTH, AidenUsageWindow.pick(listOf(true, true)))
        assertEquals(AidenUsageWindow.MONTH, AidenUsageWindow.pick(listOf(true, null)))
        assertEquals(AidenUsageWindow.LAST_30_DAYS, AidenUsageWindow.pick(listOf(true, false)))
        assertEquals(AidenUsageWindow.LAST_30_DAYS, AidenUsageWindow.pick(listOf(null)))
        assertEquals(AidenUsageWindow.LAST_30_DAYS, AidenUsageWindow.pick(emptyList()))
        assertEquals(AidenUsageWindow.MONTH.range, AidenUsageWindow.MONTH.range)
        assertEquals(AidenUsageWindow.LAST_30_DAYS.range, "30d")
    }

    @Test
    fun onlyAnInvalidRequestReadsAsTheMonthTurnedDown() {
        fun error(status: Int, code: AidenRemoteErrorCode) = AidenRemoteClientException.Server(
            statusCode = status,
            body = AidenRemoteErrorEnvelope.Body(code, "No.", "request_1", retryable = false)
        )
        assertTrue(AidenUsageWindow.refusesMonth(error(400, AidenRemoteErrorCode.INVALID_REQUEST)))
        assertFalse(AidenUsageWindow.refusesMonth(error(500, AidenRemoteErrorCode.INVALID_REQUEST)))
        assertFalse(AidenUsageWindow.refusesMonth(error(403, AidenRemoteErrorCode.CAPABILITY_DENIED)))
        assertFalse(AidenUsageWindow.refusesMonth(IllegalStateException("offline")))
        assertFalse(AidenUsageWindow.refusesMonth(null))
    }

    @Test
    fun serverHostDecidesMonthSupport() {
        assertEquals(true, AidenUsageWindow.supportsMonth(server()))
        assertEquals(false, AidenUsageWindow.supportsMonth(server(host = null)))
        assertNull(AidenUsageWindow.supportsMonth(null))
        assertEquals(true, aidenUsageChooseWindow(installation(), server(), null) == AidenUsageWindow.MONTH)
        assertEquals(AidenUsageWindow.LAST_30_DAYS, aidenUsageChooseWindow(installation(emptyList()), server(), null))
        assertEquals(
            AidenUsageWindow.MONTH,
            aidenUsageChooseWindow(installation(), null, summary(range = "month"))
        )
        assertEquals(
            AidenUsageWindow.LAST_30_DAYS,
            aidenUsageChooseWindow(installation(), null, summary(range = "30d"))
        )
    }

    // MARK: The month's figures

    @Test
    fun monthHeatmapRunsFromTheFirstToTheNewestDay() {
        val overview = AidenUsageOverview.make(
            listOf(reading(summary = summary(days = mapOf("2026-11-03" to 100, "2026-11-12" to 50)))),
            window = AidenUsageWindow.MONTH
        )
        assertEquals(12, overview.days.size)
        assertEquals("2026-11-01", overview.days.first().date)
        assertEquals("2026-11-12", overview.days.last().date)
        assertEquals(150, overview.totalTokens)
        assertEquals("this month", overview.windowPhrase)
        assertEquals(12, aidenUsageDayCount(AidenUsageWindow.MONTH, listOf(summary())))
        assertEquals(30, aidenUsageDayCount(AidenUsageWindow.LAST_30_DAYS, listOf(summary())))
        assertEquals(31, aidenUsageDayCount(AidenUsageWindow.MONTH, listOf(summary(start = "2026-11-01", end = "2026-12-02"))))
    }

    @Test
    fun monthAddsUpHostedCostAndUnpricedRuns() {
        val overview = AidenUsageOverview.make(
            listOf(
                reading("studio", "Studio", summary(cost = 12.5, unpriced = 2)),
                reading("laptop", "Laptop", summary(cost = 4.9, unpriced = 1)),
                reading("mini", "Mini", null, AidenUsageHostPhase.OFFLINE)
            ),
            window = AidenUsageWindow.MONTH
        )
        assertEquals(17.4, overview.hostedCostUsd, 0.0001)
        assertEquals(3, overview.unpricedHostedRequests)
        assertTrue(overview.showsCost)
        assertEquals("$17.40", overview.formattedCost(english))
        assertTrue(aidenUsageShowsCost(AidenUsageWindow.MONTH, 0.005))
        assertFalse(aidenUsageShowsCost(AidenUsageWindow.MONTH, 0.004))
        assertFalse(aidenUsageShowsCost(AidenUsageWindow.LAST_30_DAYS, 40.0))
        assertEquals("this month", aidenUsageWindowPhrase(AidenUsageWindow.MONTH))
        assertEquals("last 30 days", aidenUsageWindowPhrase(AidenUsageWindow.LAST_30_DAYS))
        assertEquals("$17.40", aidenUsageFormattedCost(17.4, english))
    }

    @Test
    fun offlineComputersMonthFromBeforeTheTurnIsNotThisMonth() {
        val overview = AidenUsageOverview.make(
            listOf(
                reading("studio", "Studio", summary(start = "2026-12-01", end = "2026-12-02", cost = 2.0, days = mapOf("2026-12-02" to 100))),
                reading("mini", "Mini", summary(start = "2026-11-01", end = "2026-11-30", cost = 30.0, days = mapOf("2026-11-30" to 900)), AidenUsageHostPhase.OFFLINE)
            ),
            window = AidenUsageWindow.MONTH
        )
        assertEquals(2.0, overview.hostedCostUsd, 0.0001)
        assertEquals(100, overview.totalTokens)
        assertEquals("2026-12-01", overview.days.first().date)

        val answered = AidenUsageOverview.make(
            listOf(
                reading("studio", "Studio", summary(start = "2026-12-01", end = "2026-12-01", cost = 2.0, days = mapOf("2026-12-01" to 100))),
                reading("laptop", "Laptop", summary(start = "2026-11-01", end = "2026-11-30", cost = 3.0, days = mapOf("2026-11-30" to 50)))
            ),
            window = AidenUsageWindow.MONTH
        )
        assertEquals(5.0, answered.hostedCostUsd, 0.0001)
    }

    @Test
    fun topModelsAreSummedSortedAndDisambiguatedOnlyWhenNamesCollide() {
        val studio = summary(
            requests = 6,
            models = listOf(
                usageModel(providerId = "openai", modelLabel = "GPT-5", requests = 4),
                usageModel(providerId = "local", providerLabel = "Ollama", modelId = "gpt-5", modelLabel = "GPT-5", local = true, requests = 2),
                usageModel(providerId = "anthropic", providerLabel = "Anthropic", modelId = "claude", modelLabel = "Claude", requests = 3)
            )
        )
        val laptop = summary(
            models = listOf(usageModel(providerId = "openai", modelLabel = "GPT-5", requests = 1))
        )
        val overview = AidenUsageOverview.make(
            listOf(reading("studio", "Studio", studio), reading("laptop", "Laptop", laptop)),
            window = AidenUsageWindow.MONTH
        )
        assertEquals(listOf("GPT-5", "Claude"), overview.models.map { it.label }.take(2))
        assertEquals(5, overview.models.first().requests)
        assertEquals("OpenAI", overview.models.first().detail)
        assertEquals(listOf("OpenAI", "Ollama · Local"), overview.models.filter { it.label == "GPT-5" }.map { it.detail })
        assertEquals("Ollama · Local", overview.models.first { it.local }.detail)
    }

    @Test
    fun usageHeatmapUsesSevenColumnCalendarWeeks() {
        val days = listOf(
            AidenUsageHeatmapDay("2026-08-20", 0),
            AidenUsageHeatmapDay("2026-08-21", 42),
            AidenUsageHeatmapDay("2026-08-22", 3),
            AidenUsageHeatmapDay("2026-08-23", 0)
        )
        val weeks = aidenUsageHeatmapWeeks(days)
        assertEquals(7, weeks.first().size)
        assertEquals(3, weeks.first().takeWhile { it == null }.size)
        assertEquals(days.map { it.date }, weeks.flatten().filterNotNull().map { it.date })
    }

    @Test
    fun topModelsBreakTiesAlphabetically() {
        val overview = AidenUsageOverview.make(
            listOf(
                reading(
                    summary = summary(
                        requests = 6,
                        models = listOf(
                            usageModel(modelId = "zeta", modelLabel = "Zeta", requests = 2),
                            usageModel(modelId = "alpha", modelLabel = "Alpha", requests = 2),
                            usageModel(modelId = "beta", modelLabel = "Beta", requests = 2)
                        )
                    )
                )
            ),
            window = AidenUsageWindow.MONTH
        )
        assertEquals(listOf("Alpha", "Beta", "Zeta"), overview.models.map { it.label })
    }

    @Test
    fun compactTokenCountAndSpokenDayMatchThePage() {
        assertEquals("1.2M", aidenUsageCompactTokenCount(1_234_567, english))
        assertEquals("840K", aidenUsageCompactTokenCount(840_000, english))
        assertEquals("1K", aidenUsageCompactTokenCount(1_000, english))
        assertEquals("0", aidenUsageCompactTokenCount(0, english))
        assertEquals("November 26", aidenUsageSpokenDay("2026-11-26", english))
        assertEquals("not-a-day", aidenUsageSpokenDay("not-a-day", english))
        assertEquals("November 26", aidenUsageSpokenDay("2026-11-26", english))
    }

    @Test
    fun calendarMonthPickerAndBreakdownFollowTheChosenMonth() {
        val data = summary(
            start = "2026-10-20",
            end = "2026-11-12",
            days = mapOf("2026-10-31" to 50, "2026-11-01" to 100, "2026-11-12" to 25)
        )
        assertEquals("March 2026", aidenUsageMonthLabel(YearMonth.of(2026, 3), english))
        assertTrue(aidenUsageIsCurrentMonth(YearMonth.of(2026, 11), now, ZoneId.of("UTC")))
        assertFalse(aidenUsageIsCurrentMonth(YearMonth.of(2026, 10), now, ZoneId.of("UTC")))
        assertEquals(listOf(YearMonth.of(2026, 10), YearMonth.of(2026, 11)), aidenUsageAvailableMonths(data))

        val november = aidenUsageMonthTotals(data, YearMonth.of(2026, 11))
        assertEquals(2, november.requests)
        assertEquals(125, november.tokens.total)
        assertEquals(2, november.days.size)
        val october = aidenUsageMonthTotals(data, YearMonth.of(2026, 10))
        assertEquals(50, october.tokens.total)
        assertEquals(1, october.requests)
        assertTrue(aidenUsageSummaryIsCurrentMonth(data, now, ZoneId.of("UTC")))
        assertFalse(
            aidenUsageSummaryIsCurrentMonth(
                summary(range = "month", start = "2026-10-01", end = "2026-10-31"),
                now,
                ZoneId.of("UTC")
            )
        )
        assertTrue(aidenUsageSummaryIsCurrentMonth(summary(range = "30d", end = "2026-10-31"), now, ZoneId.of("UTC")))
    }

    @Test
    fun heatmapMergesDailyTokensAndHeroFooterNamesSavedAndUnpriced() {
        val merged = aidenUsageHeatmapDays(
            merging = listOf(
                summary(end = "2026-11-02", days = mapOf("2026-11-01" to 10, "2026-11-02" to 5)),
                summary(end = "2026-11-02", days = mapOf("2026-11-02" to 7))
            ),
            count = 3
        )
        assertEquals(listOf("2026-10-31" to 0, "2026-11-01" to 10, "2026-11-02" to 12), merged.map { it.date to it.tokens })

        val overview = AidenUsageOverview.make(
            listOf(
                reading("studio", "Studio", summary(cost = 2.0, unpriced = 1), AidenUsageHostPhase.FAILED),
                reading("mini", "Mini", null, AidenUsageHostPhase.OFFLINE)
            ),
            window = AidenUsageWindow.MONTH
        )
        val footer = aidenUsageHeroFooter(
            listOf(
                reading("studio", "Studio", summary(cost = 2.0, unpriced = 1), AidenUsageHostPhase.FAILED),
                reading("mini", "Mini", null, AidenUsageHostPhase.OFFLINE)
            ),
            overview,
            english
        )
        assertEquals("Last saved figures from Studio. Mini not counted yet. 1 hosted run has no listed price and isn’t in the cost.", footer)
    }

    // MARK: By Bot

    @Test
    fun spendIsNamedFromTheComputersBotsAndUnknownRowsAreLeftOut() {
        val spending = spending(
            spendRow("relay", 17.4, limit = 20.0),
            spendRow("gone", 5.0),
            spendRow("scout", 3.15)
        )
        val named = AidenUsageBotSpend.named(
            spending,
            listOf(bot("scout", "Scout"), bot("relay", "Relay"))
        )
        assertEquals(listOf("Relay", "Scout"), named.map { it.name })
        assertEquals(20.0, named.first().limitUsd)
        assertNull(named.last().limitUsd)
        assertEquals(Instant.parse("2026-11-01T00:00:00Z"), named.first().periodStart)
    }

    @Test
    fun byBotSectionListsMostSpentFirstAndNamesMachinesOnlyWhenSeveral() {
        val one = AidenUsageBotSection.make(
            listOf(
                AidenUsageBotMachineSpend(
                    "studio", "Studio",
                    listOf(spend("scout", "Scout", 3.15), spend("relay", "Relay", 17.4, limit = 20.0)),
                    isSaved = false
                )
            ),
            isLoading = false
        )
        assertTrue(one is AidenUsageBotSection.Rows)
        val rows = (one as AidenUsageBotSection.Rows).rows
        assertEquals(listOf("Relay", "Scout"), rows.map { it.name })
        assertEquals(listOf("$17.40", "$3.15"), rows.map { it.amount(english) })
        assertEquals("$20.00 limit", rows.first().detail(english))
        assertNull(rows.last().detail(english))

        val several = AidenUsageBotSection.make(
            listOf(
                AidenUsageBotMachineSpend("studio", "Studio", listOf(spend("relay", "Relay", 17.4)), false),
                AidenUsageBotMachineSpend("laptop", "Laptop", listOf(spend("relay", "Relay", 21.0)), true),
                AidenUsageBotMachineSpend("mini", "Mini", emptyList(), false)
            ),
            isLoading = true
        )
        val multiRows = (several as AidenUsageBotSection.Rows).rows
        assertEquals(listOf("laptop/relay", "studio/relay"), multiRows.map { it.id })
        assertEquals(listOf("Laptop · Last saved", "Studio"), multiRows.map { it.detail(english) })
        assertEquals(1f, aidenUsageBotShare(21.0, 21.0), 0f)
        assertEquals(0.5f, aidenUsageBotShare(10.0, 20.0), 0f)
        assertEquals(0f, aidenUsageBotShare(1.0, 0.0), 0f)
    }

    @Test
    fun byBotRowsBreakTiesAlphabetically() {
        val section = AidenUsageBotSection.make(
            listOf(
                AidenUsageBotMachineSpend(
                    "studio", "Studio",
                    listOf(
                        spend("zoo", "Zoo", 5.0),
                        spend("alpha", "Alpha", 5.0),
                        spend("mid", "Mid", 9.0)
                    ),
                    isSaved = false
                )
            ),
            isLoading = false
        )
        val rows = (section as AidenUsageBotSection.Rows).rows
        assertEquals(listOf("Mid", "Alpha", "Zoo"), rows.map { it.name })
    }

    @Test
    fun byBotSectionIsHiddenOrLoadingWhenThereIsNoSpendYet() {
        assertEquals(AidenUsageBotSection.Hidden, AidenUsageBotSection.make(emptyList(), isLoading = false))
        assertEquals(AidenUsageBotSection.Loading, AidenUsageBotSection.make(emptyList(), isLoading = true))
    }

    @Test
    fun byBotFooterNamesTheSpanTheAmountsCover() {
        val utc = ZoneId.of("UTC")
        fun rows(vararg values: Pair<String, AidenUsageBotSpend>) = AidenUsageBotSection.make(
            values.map { (machine, row) -> AidenUsageBotMachineSpend(machine, machine.replaceFirstChar { it.uppercase() }, listOf(row), false) },
            isLoading = false
        ).let { (it as AidenUsageBotSection.Rows).rows }

        assertEquals(
            "Each Bot’s spend this month.",
            AidenUsageBotSection.footer(rows("studio" to spend("relay", "Relay", 4.0)), utc, english)
        )
        assertEquals(
            "Each Bot’s spend since Nov 12.",
            AidenUsageBotSection.footer(
                rows("studio" to spend("relay", "Relay", 4.0, periodStart = Instant.parse("2026-11-12T00:00:00Z"))),
                utc,
                english
            )
        )
        assertEquals(
            "Each Bot’s spend since its computer’s spending month began.",
            AidenUsageBotSection.footer(
                rows(
                    "studio" to spend("relay", "Relay", 4.0, periodStart = Instant.parse("2026-11-12T00:00:00Z")),
                    "laptop" to spend("scout", "Scout", 2.0)
                ),
                utc,
                english
            )
        )
    }

    @Test
    fun botSpendingIsOfferedOnlyToBotReadOnTheDesktopApp() {
        assertEquals(true, aidenUsageBotSpendingOffered(installation(), server()))
        assertEquals(false, aidenUsageBotSpendingOffered(installation(), server(AidenServerHost(AidenServerHost.Platform.LINUX, AidenServerHost.Kind.SERVER))))
        assertNull(aidenUsageBotSpendingOffered(installation(), null))
        assertEquals(false, aidenUsageBotSpendingOffered(installation(listOf(AidenRemoteCapability.SERVER_READ)), server()))
        assertEquals(false, aidenUsageBotSpendingOffered(null, server()))
    }

    // MARK: Bot status chips and recency

    @Test
    fun tickStatusDerivesDoneFailedWorkingNeedsYouPausedAndIdle() {
        fun row(botSummary: AidenBotSummary, chat: AidenBotConversationItem? = null) = AidenBotHomeRow(botSummary, chat)

        assertEquals(AidenBotTileStatus.PAUSED, row(bot(sessionState = AidenBotSessionState.PAUSED, paused = true, needsYou = true)).tileStatus(now))
        assertEquals(AidenBotTileStatus.NEEDS_YOU, row(bot(needsYou = true)).tileStatus(now))
        assertEquals(AidenBotTileStatus.NEEDS_YOU, row(bot(sessionState = AidenBotSessionState.NEEDS_MODEL)).tileStatus(now))
        assertEquals(
            AidenBotTileStatus.NEEDS_YOU,
            row(bot(), chat(state = AidenBotConversationActivityState.WAITING_FOR_APPROVAL)).tileStatus(now)
        )
        assertEquals(AidenBotTileStatus.WORKING, row(bot(sessionState = AidenBotSessionState.RUNNING)).tileStatus(now))
        assertEquals(
            AidenBotTileStatus.WORKING,
            row(bot(), chat(state = AidenBotConversationActivityState.RUNNING)).tileStatus(now)
        )
        assertEquals(AidenBotTileStatus.IDLE, row(bot(sessionState = AidenBotSessionState.INTERRUPTED)).tileStatus(now))
        assertEquals(AidenBotTileStatus.IDLE, row(bot(sessionState = AidenBotSessionState.UNAVAILABLE)).tileStatus(now))

        assertEquals(AidenBotTileStatus.FAILED, row(bot(lastTurnEnd = AidenBotLastTurnEnd.FAILED, lastActiveAt = now.minusSeconds(60))).tileStatus(now))
        assertEquals(AidenBotTileStatus.IDLE, row(bot(lastTurnEnd = AidenBotLastTurnEnd.STOPPED, lastActiveAt = now.minusSeconds(60))).tileStatus(now))

        assertEquals(AidenBotTileStatus.DONE, row(bot(lastActiveAt = now.minusSeconds(12 * 60))).tileStatus(now))
        assertEquals(AidenBotTileStatus.DONE, row(bot(lastActiveAt = now.minusSeconds(AIDEN_BOT_DONE_WINDOW_MILLIS / 1_000 - 1))).tileStatus(now))
        assertEquals(AidenBotTileStatus.IDLE, row(bot(lastActiveAt = now.minusSeconds(AIDEN_BOT_DONE_WINDOW_MILLIS / 1_000))).tileStatus(now))
        assertEquals(AidenBotTileStatus.DONE, row(bot(lastActiveAt = now.plusSeconds(60))).tileStatus(now))
        assertEquals(AidenBotTileStatus.IDLE, row(bot(lastActiveAt = now.plusSeconds(61))).tileStatus(now))
        assertEquals(AidenBotTileStatus.IDLE, row(bot()).tileStatus(now))
    }

    @Test
    fun tickStatusSummaryShowsRelativeLastActive() {
        val done = AidenBotHomeRow(bot(lastActiveAt = now.minusSeconds(12 * 60)), null)
        assertEquals(AidenBotTileStatus.DONE, done.tileStatus(now))
        assertEquals("Done · 12m ago", aidenBotStatusSummary(done, now))

        val failed = AidenBotHomeRow(bot(lastTurnEnd = AidenBotLastTurnEnd.FAILED, lastActiveAt = now.minusSeconds(12 * 60)), null)
        assertEquals("Failed", aidenBotStatusSummary(failed, now))

        val active = AidenBotHomeRow(bot(lastTurnEnd = AidenBotLastTurnEnd.STOPPED, lastActiveAt = now.minusSeconds(4 * 60)), null)
        assertEquals(AidenBotTileStatus.IDLE, active.tileStatus(now))
        assertEquals("Active 4m ago", aidenBotStatusSummary(active, now))

    }

    @Test
    fun chatStatusRaisesFailedTurnAndNeedsYouCards() {
        val runningUi = sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionUiState(
            session = null,
            knownState = AidenBotSessionState.RUNNING,
            hasLoaded = true
        )
        assertEquals(AidenBotTileStatus.WORKING, aidenBotChatStatus(bot(), runningUi, now))

        val failedEntry = AidenBotSessionEntry.FailedTurn("failed_1", createdAt = now)
        val session = sbtbiswas.AidenOnTheGo.models.AidenBotSession(
            botId = "bot_1",
            epoch = "epoch_1",
            seq = 1,
            state = AidenBotSessionState.IDLE,
            interrupted = false,
            entries = listOf(failedEntry),
            hasOlder = false,
            question = null,
            approval = null
        )
        val failedUi = sbtbiswas.AidenOnTheGo.features.bots.AidenBotSessionUiState(session = session, hasLoaded = true)
        assertEquals(AidenBotTileStatus.FAILED, aidenBotChatStatus(bot(), failedUi, now))
    }

    // MARK: Bot profile glance and intro header

    @Test
    fun profileGlanceHeaderNamesMachineStatusAndRecency() {
        assertEquals(
            "Runs on Studio Mac",
            AidenBotProfileGlance.headerLine("Studio Mac", AidenBotSessionState.IDLE, false, null, now, english)
        )
        val line = AidenBotProfileGlance.headerLine(
            "Studio Mac", AidenBotSessionState.IDLE, false, now.minusSeconds(4 * 60), now, english
        )
        assertTrue(line!!.startsWith("Runs on Studio Mac · active "))
        assertTrue(line.contains("4"))
        assertEquals(
            "Working · Runs on Studio Mac",
            AidenBotProfileGlance.headerLine("Studio Mac", AidenBotSessionState.RUNNING, false, now.minusSeconds(600), now, english)
        )
        assertEquals(
            "Paused",
            AidenBotProfileGlance.headerLine(null, AidenBotSessionState.IDLE, true, null, now, english)
        )
        assertNull(AidenBotProfileGlance.headerLine("  ", null, false, null, now, english))
    }

    @Test
    fun profileGlanceRecencyUsesNewestChatOrListTime() {
        val entries: List<AidenBotSessionEntry> = listOf(
            AidenBotSessionEntry.Message("m1", sbtbiswas.AidenOnTheGo.models.AidenBotMessageRole.USER, "Hi", createdAt = Instant.parse("2026-11-29T08:00:00Z")),
            AidenBotSessionEntry.MemoryUpdate("u1", createdAt = Instant.parse("2026-11-29T10:30:00Z"), text = "no mushrooms"),
            AidenBotSessionEntry.Message("m2", sbtbiswas.AidenOnTheGo.models.AidenBotMessageRole.ASSISTANT, "Done", createdAt = Instant.parse("2026-11-29T10:00:00Z")),
            AidenBotSessionEntry.MemoryUpdate("u2", createdAt = null)
        )
        assertEquals(Instant.parse("2026-11-29T10:30:00Z"), AidenBotProfileGlance.lastActivity(entries))
        assertNull(AidenBotProfileGlance.lastActivity(emptyList()))

        val shown = bot(lastActiveAt = Instant.parse("2026-11-29T09:00:00Z"))
        val listedLater = bot(lastActiveAt = Instant.parse("2026-11-29T11:00:00Z"))
        val listedEarlier = bot(lastActiveAt = Instant.parse("2026-11-29T08:00:00Z"))
        val other = bot(id = "bot_2", lastActiveAt = Instant.parse("2026-11-29T12:00:00Z"))
        assertEquals(
            Instant.parse("2026-11-29T11:00:00Z"),
            AidenBotProfileGlance.lastActive(shown, AidenBotList(bots = listOf(listedLater)))
        )
        assertEquals(
            shown.lastActiveAt,
            AidenBotProfileGlance.lastActive(shown, AidenBotList(bots = listOf(listedEarlier)))
        )
        assertEquals(
            shown.lastActiveAt,
            AidenBotProfileGlance.lastActive(shown, AidenBotList(bots = listOf(other)))
        )
        assertEquals(
            shown.lastActiveAt,
            AidenBotProfileGlance.lastActive(shown, AidenBotList(bots = listOf(bot())))
        )
        val opened = shown.lastActiveAtLeast(Instant.parse("2026-11-29T10:30:00Z"))
        assertEquals(Instant.parse("2026-11-29T10:30:00Z"), opened.lastActiveAt)
        assertEquals(shown.lastActiveAt, shown.lastActiveAtLeast(Instant.parse("2026-11-29T08:00:00Z")).lastActiveAt)
    }

    @Test
    fun profileGlanceMemoryChipsActionsAndCanUse() {
        val memories = memory(user = listOf("Vegetarian", "Cooks for two"), notes = listOf("Shops on Saturdays", "No mushrooms", "Likes Thai"))
        val chips = AidenBotProfileGlance.memoryChips(memories)
        assertEquals(listOf("Vegetarian", "Cooks for two", "Shops on Saturdays"), chips.first.map { it.text })
        assertEquals(2, chips.second)
        assertEquals(AidenBotMemoryStatus.REMEMBERS(2), AidenBotProfileGlance.memoryStatus(memories))
        assertEquals(AidenBotMemoryStatus.UNREADABLE, AidenBotProfileGlance.memoryStatus(memory(user = listOf("Vegetarian"), readable = false)))
        assertEquals(AidenBotMemoryStatus.EMPTY, AidenBotProfileGlance.memoryStatus(memory(user = listOf("  "))))
        assertEquals(AidenBotMemoryStatus.UNKNOWN, AidenBotProfileGlance.memoryStatus(null))

        assertEquals(listOf(AidenBotGlanceAction.CHAT), AidenBotProfileGlance.actions(offersVoice = false, canPause = false, paused = false))
        assertEquals(
            listOf(AidenBotGlanceAction.CHAT, AidenBotGlanceAction.VOICE, AidenBotGlanceAction.PAUSE),
            AidenBotProfileGlance.actions(offersVoice = true, canPause = true, paused = false)
        )
        assertEquals(
            listOf(AidenBotGlanceAction.CHAT, AidenBotGlanceAction.RESUME),
            AidenBotProfileGlance.actions(offersVoice = false, canPause = true, paused = true)
        )

        val items = AidenBotProfileGlance.canUseItems(fullAccess(), catalog())
        assertEquals(listOf("Calendar", "Web", "Research brief", "Shell", "Full Mac"), items.map { it.title })
        assertEquals("calendar", items.first().symbol)
        assertEquals("globe", items.first { it.title == "Web" }.symbol)
        assertEquals("terminal", items.first { it.title == "Shell" }.symbol)
        assertNull(items.first().access)

        val customAccess = AidenBotAccessView(
            botId = "bot_1",
            accessMode = AidenBotAccessMode.CUSTOM,
            revision = "r1",
            policyEpoch = "p1",
            summary = "Custom",
            custom = AidenBotCustomSelection(
                fileScopeIds = emptyList(),
                shellEnabled = false,
                connectionIds = listOf("connection.calendar"),
                skillIds = emptyList(),
                otherCapabilityIds = listOf("capability.web"),
                providerId = "openai",
                modelId = "gpt-5"
            )
        )
        assertEquals(listOf("Calendar", "Web"), AidenBotProfileGlance.canUseItems(customAccess, catalog()).map { it.title })
        assertEquals("calendar", AidenBotProfileGlance.routineSymbol(AidenBotRoutineSchedule.Once("2026-11-30", "09:00")))
        assertEquals("sun.max", AidenBotProfileGlance.routineSymbol(AidenBotRoutineSchedule.Daily("09:00")))
        assertEquals("clock", AidenBotProfileGlance.routineSymbol(AidenBotRoutineSchedule.Daily("18:00")))
        assertEquals("briefcase", AidenBotProfileGlance.routineSymbol(AidenBotRoutineSchedule.Weekdays("09:00")))
        assertEquals("clock", AidenBotProfileGlance.routineSymbol(null))
        assertEquals("calendar", AidenBotProfileGlance.symbolForLabel("Calendar", "connection.calendar"))
        assertEquals("envelope", AidenBotProfileGlance.symbolForLabel("Mail", "connection.gmail"))
        assertEquals("puzzlepiece.extension", AidenBotProfileGlance.symbolForLabel("Something Else", "x"))
    }

    @Test
    fun profileGlanceSummaryFromDetailKeepsSameBotsRecency() {
        val listed = bot(id = "bot_1", name = "Listed", lastActiveAt = Instant.parse("2026-11-12T09:00:00Z"), lastTurnEnd = AidenBotLastTurnEnd.FAILED)
        val detail = AidenBotDetail(
            id = "bot_1",
            name = "Detail",
            purpose = "",
            instructions = "Help",
            avatar = avatar,
            health = AidenBotHealth.READY,
            sessionState = AidenBotSessionState.IDLE,
            access = fullAccess(),
            createdAt = now.minusSeconds(86_400),
            updatedAt = now,
            revision = "r1"
        )
        val same = aidenBotSummaryFromDetail(detail, listed)
        assertEquals("Detail", same.name)
        assertEquals(Instant.parse("2026-11-12T09:00:00Z"), same.lastActiveAt)
        assertEquals(AidenBotLastTurnEnd.FAILED, same.lastTurnEnd)
        assertNull(aidenBotSummaryFromDetail(detail, bot(id = "bot_2", lastActiveAt = Instant.parse("2026-11-12T09:00:00Z"))).lastActiveAt)
        assertNull(aidenBotSummaryFromDetail(detail).lastActiveAt)
    }

    @Test
    fun introCopyFormatsSubtitleTimestampAndPlaceholder() {
        assertEquals(
            "Runs on Studio Mac · Remembers what you tell it",
            AidenBotIntroCopy.subtitle("Studio Mac", remembers = true)
        )
        assertEquals("Remembers what you tell it", AidenBotIntroCopy.subtitle("  ", remembers = true))
        assertNull(AidenBotIntroCopy.subtitle(null, remembers = false))
        assertEquals("Today 9:41 AM", AidenBotIntroCopy.timestamp(
            Instant.parse("2026-11-29T09:41:00Z"), Instant.parse("2026-11-29T12:00:00Z"), ZoneId.of("UTC"), english
        ))
        assertEquals("Yesterday 9:41 AM", AidenBotIntroCopy.timestamp(
            Instant.parse("2026-11-28T09:41:00Z"), Instant.parse("2026-11-29T12:00:00Z"), ZoneId.of("UTC"), english
        ))
        assertEquals("Nov 20, 9:41 AM", AidenBotIntroCopy.timestamp(
            Instant.parse("2026-11-20T09:41:00Z"), Instant.parse("2026-11-29T12:00:00Z"), ZoneId.of("UTC"), english
        ))
        assertEquals("Nov 20, 2025, 9:41 AM", AidenBotIntroCopy.timestamp(
            Instant.parse("2025-11-20T09:41:00Z"), Instant.parse("2026-11-29T12:00:00Z"), ZoneId.of("UTC"), english
        ))
        assertEquals("Message Meal Planner", AidenBotIntroCopy.composerPlaceholder(" Meal Planner "))
        assertEquals("Message", AidenBotIntroCopy.composerPlaceholder("  "))
        val first = AidenBotSessionEntry.Message("m1", sbtbiswas.AidenOnTheGo.models.AidenBotMessageRole.USER, "Hi", createdAt = Instant.parse("2026-11-29T09:41:00Z"))
        assertEquals(Instant.parse("2026-11-29T09:41:00Z"), AidenBotIntroCopy.startedAt(listOf(first)))
        assertNull(AidenBotIntroCopy.startedAt(emptyList()))
    }

    // MARK: Meet your Bot

    @Test
    fun hatchFlowWalksItsCardsAndNeedsAValidNameAndComputer() {
        var flow = AidenBotHatchFlow()
        val withoutComputer = mutableListOf(flow.step)
        while (flow.advance(showsComputer = false)) withoutComputer += flow.step
        assertEquals(listOf(AidenBotHatchStep.LOOK, AidenBotHatchStep.NAME, AidenBotHatchStep.CONNECTIONS), withoutComputer)
        assertTrue(flow.isLast(showsComputer = false))
        assertEquals(2, flow.position(showsComputer = false).index)
        assertEquals(3, flow.position(showsComputer = false).count)

        flow = AidenBotHatchFlow()
        val withComputer = mutableListOf(flow.step)
        while (flow.advance(showsComputer = true)) withComputer += flow.step
        assertEquals(
            listOf(AidenBotHatchStep.LOOK, AidenBotHatchStep.NAME, AidenBotHatchStep.COMPUTER, AidenBotHatchStep.CONNECTIONS),
            withComputer
        )
        val back = mutableListOf<AidenBotHatchStep>()
        while (flow.back(showsComputer = true)) back += flow.step
        assertEquals(listOf(AidenBotHatchStep.COMPUTER, AidenBotHatchStep.NAME, AidenBotHatchStep.LOOK), back)
        assertTrue(flow.isFirst(showsComputer = true))
        assertFalse(flow.back(showsComputer = true))

        flow = AidenBotHatchFlow()
        flow.advance(showsComputer = true)
        flow.advance(showsComputer = true)
        assertEquals(AidenBotHatchStep.COMPUTER, flow.step)
        assertTrue(flow.isLast(showsComputer = false))
        assertEquals(2, flow.position(showsComputer = false).index)
        assertFalse(flow.advance(showsComputer = false))
        assertEquals(AidenBotHatchStep.CONNECTIONS, flow.step)
        assertTrue(flow.back(showsComputer = false))
        assertEquals(AidenBotHatchStep.NAME, flow.step)

        flow = AidenBotHatchFlow()
        assertTrue(flow.canContinue(showsComputer = true, nameIsValid = false, machineCanStart = false))
        flow.advance(showsComputer = true)
        assertFalse(flow.canContinue(showsComputer = true, nameIsValid = false, machineCanStart = true))
        assertTrue(flow.canContinue(showsComputer = true, nameIsValid = true, machineCanStart = false))
        flow.advance(showsComputer = true)
        assertFalse(flow.canContinue(showsComputer = true, nameIsValid = true, machineCanStart = false))
        flow.advance(showsComputer = true)
        assertFalse(flow.canContinue(showsComputer = true, nameIsValid = false, machineCanStart = true))
        assertTrue(flow.canContinue(showsComputer = true, nameIsValid = true, machineCanStart = true))
    }

    @Test
    fun hatchCopyTitlesAndValidatesTheNameAndListsWhatItCanUse() {
        assertEquals("Meet your Bot", AidenBotHatchCopy.title(""))
        assertEquals("Meet your Bot", AidenBotHatchCopy.title("   "))
        assertEquals("Meet Meal Planner", AidenBotHatchCopy.title("  Meal Planner "))
        assertTrue(AidenBotHatchCopy.isValidName("Meal Planner"))
        assertTrue(AidenBotHatchCopy.isValidName("  Meal Planner  "))
        assertFalse(AidenBotHatchCopy.isValidName(""))
        assertFalse(AidenBotHatchCopy.isValidName("   \n"))
        assertFalse(AidenBotHatchCopy.isValidName("x".repeat(10_000)))

        val items = AidenBotHatchCopy.canUseItems(catalog())
        assertEquals(listOf("Calendar", "Web", "Files", "Terminal", "Research brief"), items.map { it.title })
        assertEquals("calendar", items.first().symbol)
        assertEquals("globe", items.first { it.title == "Web" }.symbol)
        assertTrue(items.all { it.access == AidenBotCapabilityAccess.ALLOWED })
        assertEquals(items.map { it.id }.toSet().size, items.size)
        assertEquals(items.size, items.map { it.id }.toSet().size)
    }

    // MARK: Saved to memory

    @Test
    fun savedMemoryCaptionNamesTheTextOrFallsBackCleanly() {
        assertEquals("Saved to memory: no mushrooms", aidenBotMemoryLine(listOf("no mushrooms")))
        assertEquals("Saved to memory: no mushrooms, likes Thai", aidenBotMemoryLine(listOf(" no mushrooms ", "likes Thai", "no mushrooms")))
        assertEquals("Memory updated", aidenBotMemoryLine(emptyList()))
        assertEquals("Memory updated", aidenBotMemoryLine(listOf(null, "   ")))
        assertEquals("Saved to memory: weekly digest", aidenBotMemoryLine(listOf("weekly digest"), fallback = "Old copy", prefix = "Saved to memory"))

        val entries: List<AidenBotSessionEntry> = listOf(
            AidenBotSessionEntry.MemoryUpdate("u1", createdAt = now, text = "no mushrooms"),
            AidenBotSessionEntry.MemoryUpdate("u2", createdAt = now, text = "  ")
        )
        assertEquals("Saved to memory: no mushrooms", aidenBotMemoryRowLabel(entries, listOf("u1", "u2")))
        assertEquals("Saved to memory: no mushrooms", aidenBotMemoryRowLabel(entries, listOf("u1"), fallback = "Fallback", prefix = "Saved to memory"))
        assertEquals("Memory updated", aidenBotMemoryRowLabel(entries, listOf("u2")))
        assertEquals("Memory updated", aidenBotMemoryRowLabel(entries, listOf("u3")))
    }

    @Test
    fun relativeAgeAndIntroStatusHelpersAreStableAtTheEdges() {
        assertEquals("just now", aidenBotRelativeAgo(now, now))
        assertEquals("4m ago", aidenBotRelativeAgo(now.minusSeconds(4 * 60), now))
        assertEquals("2h ago", aidenBotRelativeAgo(now.minusSeconds(2 * 3600), now))
        assertEquals("3d ago", aidenBotRelativeAgo(now.minusSeconds(3 * 86_400), now))
        val icon = aidenBotCapabilityIcon("calendar")
        assertTrue(icon != aidenBotCapabilityIcon("unknown"))
    }
}
