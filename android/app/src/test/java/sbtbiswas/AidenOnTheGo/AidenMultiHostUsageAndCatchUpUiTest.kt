package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.features.chat.aidenCatchUpExitGuard
import sbtbiswas.AidenOnTheGo.features.chat.aidenCatchUpNeedsDiscardPrompt
import sbtbiswas.AidenOnTheGo.features.chat.aidenCatchUpNextGuard
import sbtbiswas.AidenOnTheGo.features.chat.aidenCatchUpNextLabel
import sbtbiswas.AidenOnTheGo.features.chat.aidenCatchUpShowsNext
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionIssue
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingIdentity
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineStatus
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedMachineFilter
import sbtbiswas.AidenOnTheGo.features.shell.aidenMachineConnectionInfo
import sbtbiswas.AidenOnTheGo.features.shell.aidenMachineRows
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotMachineSpend
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotSection
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotSpend
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageBotSpendCache
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHostPhase
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHostReading
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageOverview
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageWindow
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageBotSpendCacheKey
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageClientCurrent
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageFilterBotMachineSpends
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageFilterReadings
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageMergedSummary
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageMergeProviders
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageOfflineExcluded
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageStoreBotSpend
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.models.AidenProvider
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.models.AidenUsageDay
import sbtbiswas.AidenOnTheGo.models.AidenUsageModel
import sbtbiswas.AidenOnTheGo.models.AidenUsageSummary
import sbtbiswas.AidenOnTheGo.models.AidenUsageTokens
import sbtbiswas.AidenOnTheGo.models.AidenUsageTotals
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenReadSnapshotCache
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.time.Instant

class AidenMultiHostUsageAndCatchUpUiTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val now = Instant.parse("2026-12-29T12:00:00Z")
    private val avatar = AidenBotAvatarView(
        semantic = AidenBotSemanticAvatar.Recipe(
            AidenBotAvatarRecipe(shape = AidenBotAvatarShape.WISP, color = AidenBotAvatarColor.LILAC)
        )
    )

    private fun tokens(
        input: Int = 0,
        output: Int = 0,
        cacheRead: Int = 0,
        cacheWrite: Int = 0,
        reasoning: Int = 0,
        total: Int = input + output + cacheRead + cacheWrite + reasoning
    ) = AidenUsageTokens(
        input = input,
        output = output,
        cacheRead = cacheRead,
        cacheWrite = cacheWrite,
        cacheWrite1h = null,
        reasoning = reasoning,
        total = total
    )

    private fun sumTokens(parts: List<AidenUsageTokens>): AidenUsageTokens = AidenUsageTokens(
        input = parts.sumOf { it.input },
        output = parts.sumOf { it.output },
        cacheRead = parts.sumOf { it.cacheRead },
        cacheWrite = parts.sumOf { it.cacheWrite },
        cacheWrite1h = null,
        reasoning = parts.sumOf { it.reasoning },
        total = parts.sumOf { it.total }
    )

    private fun day(
        date: String,
        total: Int,
        input: Int = total,
        output: Int = 0,
        requests: Int = 1,
        cost: Double = 0.0
    ) = AidenUsageDay(
        date = date,
        requests = requests,
        reportedTokenRequests = requests,
        unmeteredRequests = 0,
        tokens = tokens(input = input, output = output, total = total),
        hostedCostUsd = cost
    )

    private fun model(
        providerId: String,
        providerLabel: String,
        modelId: String,
        modelLabel: String,
        requests: Int,
        total: Int,
        local: Boolean = false
    ) = AidenUsageModel(
        providerId = providerId,
        providerLabel = providerLabel,
        modelId = modelId,
        modelLabel = modelLabel,
        local = local,
        requests = requests,
        reportedTokenRequests = requests,
        unmeteredRequests = 0,
        tokens = tokens(input = total, total = total),
        hostedCostUsd = 0.0
    )

    private fun summary(
        start: String = "2026-12-01",
        end: String = "2026-12-29",
        days: List<AidenUsageDay>,
        models: List<AidenUsageModel> = emptyList(),
        range: String = "month"
    ): AidenUsageSummary {
        val tokens = sumTokens(days.map { it.tokens })
        val requests = days.sumOf { it.requests }
        return AidenUsageSummary(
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
                unpricedHostedRequests = 0,
                hostedCostUsd = days.sumOf { it.hostedCostUsd },
                activeDays = days.count { it.tokens.total > 0 },
                currentStreak = 1,
                longestStreak = 1,
                tokens = tokens
            ),
            days = days,
            models = models
        )
    }

    private fun reading(
        instanceId: String,
        name: String,
        phase: AidenUsageHostPhase,
        summary: AidenUsageSummary? = null
    ) = AidenUsageHostReading(instanceId = instanceId, name = name, phase = phase, summary = summary)

    private fun botSpend(botId: String, name: String, spentUsd: Double) = AidenUsageBotSpend(
        botId = botId,
        name = name,
        avatar = avatar.semantic,
        spentUsd = spentUsd,
        limitUsd = null,
        periodStart = Instant.parse("2026-12-01T00:00:00Z")
    )

    private fun installation(instanceId: String, name: String): AidenInstallation = AidenInstallation(
        instanceId = instanceId,
        deviceId = "phone-$instanceId",
        name = name,
        endpoint = "https://$instanceId.local:7443",
        serverSpkiSha256 = "sha256/test",
        deviceCapabilities = listOf(
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.WORKSPACE_READ,
            AidenRemoteCapability.SCHEDULE_READ
        ),
        serverCapabilities = listOf(
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.WORKSPACE_READ,
            AidenRemoteCapability.SCHEDULE_READ
        ),
        createdAt = Instant.parse("2026-01-01T00:00:00Z")
    )

    private fun workspace(id: String, name: String) = AidenWorkspace(
        id = id,
        name = name,
        permission = AidenWorkspacePermission.ASK,
        hasFolder = true,
        revision = "rev-$id"
    )

    private fun chatSummary(id: String, title: String) = AidenChatSummary(
        id = id,
        workspaceId = "ws",
        title = title,
        titlePending = false,
        createdAt = now.minusSeconds(600),
        updatedAt = now.minusSeconds(60),
        revision = "rev-$id",
        activity = AidenChatSummaryActivity.IDLE,
        rowStateWire = AidenChatRowState.WORKING.wire
    )

    @Test
    fun multiHostUsageAggregatesTokensDaysModelsAndByBotSpending() {
        val studioMac = summary(
            days = listOf(
                day("2026-12-28", total = 100, input = 60, output = 40, requests = 2, cost = 0.10),
                day("2026-12-29", total = 50, input = 30, output = 20, requests = 1)
            ),
            models = listOf(
                model("openai", "OpenAI", "gpt-5", "GPT-5", requests = 2, total = 120),
                model("anthropic", "Anthropic", "claude", "Claude", requests = 1, total = 30)
            )
        )
        val macBook = summary(
            days = listOf(
                day("2026-12-27", total = 70, input = 70, output = 0, requests = 1, cost = 0.05),
                day("2026-12-28", total = 200, input = 120, output = 80, requests = 4, cost = 0.15),
                day("2026-12-29", total = 30, input = 20, output = 10, requests = 1)
            ),
            models = listOf(
                model("openai", "OpenAI", "gpt-5", "GPT-5", requests = 3, total = 240),
                model("ollama", "Ollama", "llama", "Llama", requests = 2, total = 60, local = true)
            )
        )
        val readings = listOf(
            reading("mac-a", "Studio Mac", AidenUsageHostPhase.ANSWERED, studioMac),
            reading("mac-b", "MacBook Pro", AidenUsageHostPhase.ANSWERED, macBook)
        )

        val overview = AidenUsageOverview.make(readings, AidenUsageWindow.MONTH, "%1\$s · Local")
        assertEquals(450, overview.totalTokens)
        assertEquals(9, overview.totalRequests)
        assertEquals(0.30, overview.hostedCostUsd, 0.0001)
        assertEquals(29, overview.days.size)
        assertEquals(300, overview.days.first { it.date == "2026-12-28" }.tokens)
        assertEquals(80, overview.days.first { it.date == "2026-12-29" }.tokens)
        assertEquals(70, overview.days.first { it.date == "2026-12-27" }.tokens)
        assertEquals(0, overview.days.first { it.date == "2026-12-01" }.tokens)
        assertEquals(
            listOf("openai:gpt-5:false" to 5, "ollama:llama:true" to 2, "anthropic:claude:false" to 1),
            overview.models.map { it.id to it.requests }
        )

        val merged = aidenUsageMergedSummary(readings, AidenUsageWindow.MONTH)!!
        assertEquals(9, merged.totals.requests)
        assertEquals(300, merged.totals.tokens.input)
        assertEquals(150, merged.totals.tokens.output)
        assertEquals(450, merged.totals.tokens.total)
        assertEquals(0.30, merged.totals.hostedCostUsd, 0.0001)
        assertEquals(3, merged.days.count { it.tokens.total > 0 })
        assertEquals(300, merged.days.first { it.date == "2026-12-28" }.tokens.total)
        assertEquals(5, merged.models.first { it.id == "openai:gpt-5:false" }.requests)

        val spends = listOf(
            AidenUsageBotMachineSpend(
                instanceId = "mac-a",
                name = "Studio Mac",
                rows = listOf(botSpend("writer", "Writer", 2.50)),
                isSaved = false
            ),
            AidenUsageBotMachineSpend(
                instanceId = "mac-b",
                name = "MacBook Pro",
                rows = listOf(botSpend("scout", "Scout", 1.25)),
                isSaved = false
            )
        )
        val section = AidenUsageBotSection.make(spends, isLoading = false)
        assertTrue(section is AidenUsageBotSection.Rows)
        val rows = (section as AidenUsageBotSection.Rows).rows
        assertEquals(listOf("Writer", "Scout"), rows.map { it.name })
        assertEquals(listOf(2.50, 1.25), rows.map { it.spentUsd })
        assertEquals(listOf("Studio Mac", "MacBook Pro"), rows.map { it.machine })

        // Per-computer filtering narrows readings, overview, summary and By Bot spend.
        val macBookOnly = AidenUnifiedMachineFilter.Machine("mac-b")
        val filteredReadings = aidenUsageFilterReadings(readings, macBookOnly)
        assertEquals(listOf("mac-b"), filteredReadings.map { it.instanceId })
        val filteredOverview = AidenUsageOverview.make(filteredReadings, AidenUsageWindow.MONTH)
        assertEquals(300, filteredOverview.totalTokens)
        assertEquals(listOf("openai:gpt-5:false" to 3, "ollama:llama:true" to 2), filteredOverview.models.map { it.id to it.requests })
        val filteredSummary = aidenUsageMergedSummary(filteredReadings, AidenUsageWindow.MONTH)!!
        assertEquals(300, filteredSummary.totals.tokens.total)
        val filteredSpends = aidenUsageFilterBotMachineSpends(spends, macBookOnly)
        assertEquals(listOf("mac-b"), filteredSpends.map { it.instanceId })
        val filteredSection = AidenUsageBotSection.make(filteredSpends, isLoading = false) as AidenUsageBotSection.Rows
        assertEquals(listOf("Scout"), filteredSection.rows.map { it.name })
        assertNull(filteredSection.rows.single().machine)
    }

    @Test
    fun offlineComputerIsExcludedAndNamedInNotice() {
        val studioMac = summary(
            days = listOf(
                day("2026-12-28", total = 100, input = 60, output = 40, requests = 2, cost = 0.10),
                day("2026-12-29", total = 50, input = 30, output = 20, requests = 1)
            )
        )
        val online = reading("mac-a", "Studio Mac", AidenUsageHostPhase.ANSWERED, studioMac)
        val offline = reading("mac-b", "MacBook Pro", AidenUsageHostPhase.OFFLINE, null)
        val readings = listOf(online, offline)

        val excluded = aidenUsageOfflineExcluded(readings)
        assertEquals(listOf("mac-b"), excluded.map { it.instanceId })
        assertEquals(listOf("MacBook Pro"), excluded.map { it.name })
        assertFalse(offline.isCounted)

        val overview = AidenUsageOverview.make(readings, AidenUsageWindow.MONTH)
        assertTrue(overview.hasFigures)
        assertEquals(150, overview.totalTokens)
        assertEquals(3, overview.totalRequests)
        assertEquals(0.10, overview.hostedCostUsd, 0.0001)
        val merged = aidenUsageMergedSummary(readings, AidenUsageWindow.MONTH)!!
        assertEquals(150, merged.totals.tokens.total)
        assertEquals(0.10, merged.totals.hostedCostUsd, 0.0001)
    }

    @Test
    fun unifiedMachinePreferencesStoreMapsLiveHostSummariesIntoRows() = runBlocking {
        val store = AidenMachinePreferencesStore(tempFolder.newFolder("unified-machine-prefs"))
        try {
            store.awaitLoaded()
            val studio = installation("mac-a", "Studio Mac")
            val laptop = installation("mac-b", "MacBook Pro")
            store.preferences(studio.instanceId)
            store.preferences(laptop.instanceId)
            store.update(laptop.instanceId) {
                it.copy(nameOverride = "Build MacBook", kind = AidenMachineKind.MACBOOK)
            }
            store.update(studio.instanceId) { it.copy(isHidden = true) }
            store.setDefaultRunOn(laptop.instanceId)

            val serverA = AidenServer(
                instanceId = studio.instanceId,
                name = "Studio Mac",
                appVersion = "0.74.1",
                capabilities = emptyList(),
                host = AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.DESKTOP)
            )
            val onlineA = AidenHostSummaryState(
                instanceId = studio.instanceId,
                installation = studio,
                pairing = AidenPairingIdentity(studio.instanceId, studio.deviceId, studio.createdAt),
                connectionState = AidenConnectionState.CONNECTED,
                connectionIssue = null,
                serverInfo = serverA,
                workspaces = listOf(workspace("ws-a", "Alpha"), workspace("ws-b", "Beta"), workspace("ws-c", "Gamma")),
                chats = listOf(chatSummary("chat-1", "One"), chatSummary("chat-2", "Two"), chatSummary("chat-3", "Three"), chatSummary("chat-4", "Four")),
                bots = emptyList(),
                needsYouCount = 0,
                activeRunCount = 2
            )
            val offlineIssue = AidenConnectionIssue("Pairing required", "Pair again", canRetry = false, pairAgain = true)
            val needsPairingB = AidenHostSummaryState(
                instanceId = laptop.instanceId,
                installation = laptop,
                pairing = AidenPairingIdentity(laptop.instanceId, laptop.deviceId, laptop.createdAt),
                connectionState = AidenConnectionState.OFFLINE,
                connectionIssue = offlineIssue,
                serverInfo = null,
                workspaces = emptyList(),
                chats = emptyList(),
                bots = emptyList(),
                needsYouCount = 0,
                activeRunCount = 0
            )

            val infoA = aidenMachineConnectionInfo(onlineA)
            assertEquals(AidenMachineStatus.ONLINE, infoA.status)
            assertEquals(serverA, infoA.server)
            assertEquals(3, infoA.workspaceCount)
            assertEquals(4, infoA.openChats)
            assertEquals(2, infoA.activeRunCount)
            assertFalse(infoA.isReconnecting)

            val infoB = aidenMachineConnectionInfo(needsPairingB)
            assertEquals(AidenMachineStatus.NEEDS_PAIRING, infoB.status)
            assertNull(infoB.server)
            assertEquals(0, infoB.workspaceCount)

            val rows = aidenMachineRows(
                connections = listOf(infoA, infoB),
                preferences = store.snapshot.value.machines,
                activeInstanceId = store.snapshot.value.defaultRunOnInstanceId
            )
            assertEquals(2, rows.size)
            assertEquals("Studio Mac", rows[0].name)
            assertTrue(rows[0].isHidden)
            assertEquals(AidenMachineStatus.ONLINE, rows[0].status)
            assertEquals("0.74.1", rows[0].appVersion)
            assertEquals(4, rows[0].openChats)
            assertEquals(2, rows[0].activeRunCount)
            assertEquals("Build MacBook", rows[1].name)
            assertEquals(AidenMachineKind.MACBOOK, rows[1].kind)
            assertEquals(laptop.instanceId, store.snapshot.value.defaultRunOnInstanceId)
            assertTrue(rows[1].isSelected)
            assertFalse(rows[0].isSelected)
            assertEquals(AidenMachineStatus.NEEDS_PAIRING, rows[1].status)
            assertFalse(rows[1].offersReconnect)
            assertFalse(rows[1].canReconnect)
            assertEquals(laptop.instanceId, store.defaultRunOnInstanceId())
        } finally {
            store.close()
        }
    }

    @Test
    fun usageClientCurrentRejectsMismatchedPairingWithSameInstanceId() {
        val client = AidenRemoteClient("https://mac-a.local:7443", "credential")
        val otherClient = AidenRemoteClient("https://mac-a.local:7443", "credential")
        val pairing = AidenPairingIdentity("mac-a", "phone-a", Instant.parse("2026-01-01T00:00:00Z"))
        val otherDevice = AidenPairingIdentity("mac-a", "phone-b", Instant.parse("2026-01-01T00:00:00Z"))
        val rePaired = AidenPairingIdentity("mac-a", "phone-a", Instant.parse("2026-02-01T00:00:00Z"))

        assertTrue(aidenUsageClientCurrent(client, pairing, pairing, client))
        assertFalse(aidenUsageClientCurrent(client, otherDevice, pairing, client))
        assertFalse(aidenUsageClientCurrent(client, rePaired, pairing, client))
        assertFalse(aidenUsageClientCurrent(otherClient, pairing, pairing, client))
        assertFalse(aidenUsageClientCurrent(null, pairing, pairing, client))
        assertFalse(aidenUsageClientCurrent(client, pairing, null, client))
    }

    @Test
    fun usageProviderCatalogMergeDeduplicatesAcrossHosts() {
        val openAiFirst = AidenProvider(id = "openai", label = "OpenAI", models = emptyList())
        val anthropic = AidenProvider(id = "anthropic", label = "Anthropic", models = emptyList())
        val openAiDuplicate = AidenProvider(id = "openai", label = "OpenAI duplicate", models = emptyList())
        val ollama = AidenProvider(id = "ollama", label = "Ollama", models = emptyList())

        val merged = aidenUsageMergeProviders(
            listOf(
                listOf(openAiFirst, anthropic),
                listOf(openAiDuplicate),
                listOf(ollama, anthropic.copy(label = "Anthropic duplicate"))
            )
        )

        assertEquals(listOf("openai", "anthropic", "ollama"), merged.map { it.id })
        assertEquals("OpenAI", merged.first().label)
        assertEquals("Anthropic", merged[1].label)
    }

    @Test
    fun usageBotSpendCacheRoundTripsNonActiveHostSpend() {
        val cache = AidenReadSnapshotCache(tempFolder.newFolder("bot-spend-snapshots"))
        val deviceId = "phone-mac-b"
        val rows = listOf(botSpend("writer", "Writer", 2.50), botSpend("scout", "Scout", 1.25))

        assertEquals("usage-by-bot\u0000$deviceId", aidenUsageBotSpendCacheKey(deviceId))
        assertTrue(aidenUsageStoreBotSpend(cache, "mac-b", deviceId, rows))
        val loaded = AidenUsageBotSpendCache.load(cache, "mac-b", deviceId)
        assertEquals(rows, loaded)
        assertNull(AidenUsageBotSpendCache.load(cache, "mac-b", "phone-other"))
    }

    @Test
    fun catchUpNextGuardsRemainingCountAndDiscardPrompt() {
        val next: () -> Unit = {}
        val showing = aidenCatchUpNextGuard(catchUpRemaining = 3, onCatchUpNext = next, holdsAttachments = false)
        assertTrue(showing.showsButton)
        assertEquals(3, showing.remainingCount)
        assertFalse(showing.needsDiscardPrompt)

        val withAttachments = aidenCatchUpNextGuard(catchUpRemaining = 1, onCatchUpNext = next, holdsAttachments = true)
        assertTrue(withAttachments.showsButton)
        assertEquals(1, withAttachments.remainingCount)
        assertTrue(withAttachments.needsDiscardPrompt)

        val noRemaining = aidenCatchUpNextGuard(catchUpRemaining = null, onCatchUpNext = next, holdsAttachments = true)
        assertFalse(noRemaining.showsButton)
        assertEquals(0, noRemaining.remainingCount)
        assertFalse(noRemaining.needsDiscardPrompt)

        val noNext = aidenCatchUpNextGuard(catchUpRemaining = 2, onCatchUpNext = null, holdsAttachments = true)
        assertFalse(noNext.showsButton)
        assertEquals(2, noNext.remainingCount)
        assertFalse(noNext.needsDiscardPrompt)

        assertTrue(aidenCatchUpShowsNext(2, next))
        assertFalse(aidenCatchUpShowsNext(null, next))
        assertFalse(aidenCatchUpShowsNext(2, null))
        assertFalse(aidenCatchUpNeedsDiscardPrompt(false))
        assertTrue(aidenCatchUpNeedsDiscardPrompt(true))

        assertEquals("Next (3)", aidenCatchUpNextLabel(3))
        assertEquals("Done", aidenCatchUpNextLabel(1))
        assertEquals("Done", aidenCatchUpNextLabel(0))

        val exitWithoutAttachments = aidenCatchUpExitGuard(holdsAttachments = false, onCatchUpExit = next)
        assertTrue(exitWithoutAttachments.showsButton)
        assertFalse(exitWithoutAttachments.needsDiscardPrompt)
        val exitWithAttachments = aidenCatchUpExitGuard(holdsAttachments = true, onCatchUpExit = next)
        assertTrue(exitWithAttachments.showsButton)
        assertTrue(exitWithAttachments.needsDiscardPrompt)
        val exitHidden = aidenCatchUpExitGuard(holdsAttachments = true, onCatchUpExit = null)
        assertFalse(exitHidden.showsButton)
        assertFalse(exitHidden.needsDiscardPrompt)
    }
}
