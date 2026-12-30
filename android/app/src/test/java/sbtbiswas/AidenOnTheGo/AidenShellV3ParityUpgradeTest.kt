package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.features.shell.AidenDockScrubbing
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomeDigestEmptyMode
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomePlaceholderCycle
import sbtbiswas.AidenOnTheGo.features.shell.AidenHomeScreenState
import sbtbiswas.AidenOnTheGo.features.shell.AidenInboxCardPosition
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineCapability
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineConnectionInfo
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineStatus
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnCopy
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnPower
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnResolver
import sbtbiswas.AidenOnTheGo.features.shell.AidenRunOnTone
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxStore
import sbtbiswas.AidenOnTheGo.features.shell.aidenDockRecentsPopoverEnabled
import sbtbiswas.AidenOnTheGo.features.shell.aidenDockRecentsTabFor
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeDigestCutoff
import sbtbiswas.AidenOnTheGo.features.shell.aidenHomeDigestEmptyMode
import sbtbiswas.AidenOnTheGo.features.shell.aidenInboxCardPositions
import sbtbiswas.AidenOnTheGo.features.shell.aidenInboxOfflineHosts
import sbtbiswas.AidenOnTheGo.features.shell.aidenMachineCapabilities
import sbtbiswas.AidenOnTheGo.features.shell.aidenMachineRows
import sbtbiswas.AidenOnTheGo.features.shell.aidenSearchBotAvatar
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxNotice
import sbtbiswas.AidenOnTheGo.models.AidenAppRouteV3
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineNotification
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineNotificationStatus
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentKind
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPin
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinKind
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinsStore
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeDigestBuilder
import sbtbiswas.AidenOnTheGo.models.AidenHomeFeedEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenSearchRelevance
import sbtbiswas.AidenOnTheGo.models.AidenSearchResult
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.File
import java.time.Instant
import java.time.ZoneOffset

@OptIn(ExperimentalCoroutinesApi::class)
class AidenShellV3ParityUpgradeTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    private val now: Instant = Instant.parse("2026-07-01T19:00:00Z")

    private fun sampleAvatar(
        shape: AidenBotAvatarShape = AidenBotAvatarShape.WISP,
        color: AidenBotAvatarColor = AidenBotAvatarColor.LILAC
    ): AidenBotAvatarView = AidenBotAvatarView(
        semantic = AidenBotSemanticAvatar.Recipe(AidenBotAvatarRecipe(shape = shape, color = color))
    )

    private fun sampleChat(
        id: String,
        title: String = "Chat $id",
        unread: Boolean = true,
        updatedAt: Instant = now.minusSeconds(120),
        doneAt: Instant? = null,
        snoozedUntil: Instant? = null,
        rowState: AidenChatRowState = AidenChatRowState.IDLE
    ): AidenChatSummary = AidenChatSummary(
        id = id,
        workspaceId = "ws-1",
        title = title,
        titlePending = false,
        createdAt = updatedAt.minusSeconds(600),
        updatedAt = updatedAt,
        revision = "rev-$id",
        activity = if (rowState == AidenChatRowState.IDLE) {
            AidenChatSummaryActivity.IDLE
        } else {
            AidenChatSummaryActivity.ACTIVE
        },
        rowStateWire = rowState.wire,
        unread = unread,
        lastAssistantAt = updatedAt,
        doneAt = doneAt,
        snoozedUntil = snoozedUntil,
        triageRevision = 1
    )

    private fun sampleWorkspace(id: String = "ws-1", name: String = "Aiden"): AidenWorkspace =
        AidenWorkspace(
            id = id,
            name = name,
            permission = AidenWorkspacePermission.ASK,
            hasFolder = true,
            revision = "rev-$id"
        )

    private fun sampleBot(
        id: String = "bot-1",
        name: String = "Researcher",
        updatedAt: Instant = now.minusSeconds(300)
    ): AidenBotSummary = AidenBotSummary(
        id = id,
        name = name,
        purpose = "Tracks PRs",
        avatar = sampleAvatar(),
        health = AidenBotHealth.READY,
        sessionState = AidenBotSessionState.IDLE,
        paused = false,
        createdAt = updatedAt.minusSeconds(86_400),
        updatedAt = updatedAt,
        revision = "rev-$id"
    )

    private fun sampleInstallation(
        instanceId: String,
        deviceId: String = "dev-$instanceId",
        name: String = "Studio",
        capabilities: List<AidenRemoteCapability> = listOf(
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.CHAT_WRITE
        )
    ): AidenInstallation = AidenInstallation(
        instanceId = instanceId,
        deviceId = deviceId,
        name = name,
        endpoint = "https://$instanceId.ts.net:7443",
        serverSpkiSha256 = "sha256-$instanceId",
        deviceCapabilities = capabilities,
        serverCapabilities = capabilities,
        createdAt = now.minusSeconds(86_400)
    )

    // MARK: 1. Unified Inbox optimistic triage, undo, loading, card positions, offline hosts

    @Test
    fun unifiedInboxStoreSupportsOptimisticMarkReadDoneSnoozeDeleteAndUndo() = runTest {
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })
        store.setLoading(true)
        assertTrue(store.state.value.isLoading)

        val chatA = sampleChat("chat-a", title = "Deploy check", unread = true)
        val chatB = sampleChat("chat-b", title = "Release notes", unread = false)
        val host = AidenUnifiedInboxHostInput(
            instanceId = "mac-1",
            deviceId = "dev-1",
            machineName = "Studio",
            isOnline = true,
            chats = listOf(chatA, chatB),
            workspaces = listOf(sampleWorkspace()),
            supportsReadState = true,
            supportsTriage = true
        )
        store.setHosts(listOf(host))
        store.setSegment(AidenInboxSegment.RECENT)
        assertFalse(store.state.value.isLoading)

        // Mark read clears unread dot optimistically without creating an Undo notice.
        val entryA = store.state.value.recent.first { it.id == "chat-a" }
        assertTrue(entryA.unread)
        assertTrue(store.markRead(entryA))
        assertFalse(store.state.value.recent.first { it.id == "chat-a" }.unread)
        assertNull(store.state.value.notice)

        // Toggle Done moves chat to Done and posts an undoable notice; Undo restores it.
        val updatedA = store.state.value.recent.first { it.id == "chat-a" }
        val doneNotice = store.toggleDone(updatedA)
        assertNotNull(doneNotice)
        assertEquals(doneNotice?.id, store.state.value.notice?.id)
        assertTrue(store.state.value.recent.none { it.id == "chat-a" })
        assertTrue(store.state.value.done.any { it.id == "chat-a" })
        assertTrue(store.undoNotice(doneNotice))
        assertNull(store.state.value.notice)
        assertTrue(store.state.value.recent.any { it.id == "chat-a" })

        // Snooze hides chat and Undo puts it back.
        val entryB = store.state.value.recent.first { it.id == "chat-b" }
        val snoozeNotice = store.snooze(entryB, now.plusSeconds(3_600))
        assertNotNull(snoozeNotice)
        assertTrue(snoozeNotice?.notice is AidenInboxNotice.Changed)
        assertTrue(store.state.value.recent.none { it.id == "chat-b" })
        assertTrue(store.undoNotice())
        assertTrue(store.state.value.recent.any { it.id == "chat-b" })

        // Delete removes online chat; offline chat is refused.
        val toDelete = store.state.value.recent.first { it.id == "chat-b" }
        assertTrue(store.deleteChat(toDelete))
        assertTrue(store.state.value.recent.none { it.id == "chat-b" })

        val offlineHost = host.copy(instanceId = "mac-2", deviceId = "dev-2", isOnline = false, chats = listOf(chatB))
        store.updateHost(offlineHost)
        val offlineEntry = store.state.value.recent.first { it.instanceId == "mac-2" && it.id == "chat-b" }
        assertFalse(store.deleteChat(offlineEntry))
    }

    @Test
    fun unifiedInboxCardPositionsAndOfflineHostsMatchGroupedRowRules() = runTest {
        val store = AidenUnifiedInboxStore(scope = backgroundScope, now = { now })
        val chats = listOf(
            sampleChat("c1", updatedAt = now.minusSeconds(10)),
            sampleChat("c2", updatedAt = now.minusSeconds(20)),
            sampleChat("c3", updatedAt = now.minusSeconds(30)),
            sampleChat("c4", updatedAt = now.minusSeconds(40)),
            sampleChat("c5", updatedAt = now.minusSeconds(50))
        )
        val onlineHost = AidenUnifiedInboxHostInput(
            instanceId = "mac-1",
            deviceId = "dev-1",
            machineName = "Studio",
            isOnline = true,
            chats = chats,
            workspaces = listOf(sampleWorkspace())
        )
        val offlineHost = AidenUnifiedInboxHostInput(
            instanceId = "mac-2",
            deviceId = "dev-2",
            machineName = "Laptop",
            isOnline = false
        )
        val blockedOfflineHost = AidenUnifiedInboxHostInput(
            instanceId = "mac-3",
            deviceId = "dev-3",
            machineName = "Old Mac",
            isOnline = false,
            isBlocked = true
        )
        store.setHosts(listOf(onlineHost, offlineHost, blockedOfflineHost))
        store.setSegment(AidenInboxSegment.RECENT)

        val rows = store.state.value.recent
        // Split by treating c4 as a prompt card: [c1, c2, c3] -> TOP, MIDDLE, BOTTOM; [c5] -> ONLY.
        val positions = aidenInboxCardPositions(rows) { it.id == "c4" }
        assertEquals(AidenInboxCardPosition.TOP, positions[rows.first { it.id == "c1" }.key])
        assertEquals(AidenInboxCardPosition.MIDDLE, positions[rows.first { it.id == "c2" }.key])
        assertEquals(AidenInboxCardPosition.BOTTOM, positions[rows.first { it.id == "c3" }.key])
        assertNull(positions[rows.first { it.id == "c4" }.key])
        assertEquals(AidenInboxCardPosition.ONLY, positions[rows.first { it.id == "c5" }.key])

        val allOffline = aidenInboxOfflineHosts(store.state.value.hosts, selectedMachineId = null)
        assertEquals(listOf("mac-2"), allOffline.map { it.instanceId })
        val filteredOnline = aidenInboxOfflineHosts(store.state.value.hosts, selectedMachineId = "mac-1")
        assertTrue(filteredOnline.isEmpty())
    }

    // MARK: 2. Home digest 24h cutoff, empty modes, placeholder cycling & greetingName

    @Test
    fun homeDigestUsesTwentyFourHourCutoffAndKeepsLastVisitForAwayCaption() {
        val cutoff = aidenHomeDigestCutoff(now)
        assertEquals(now.minusSeconds(86_400), cutoff)

        val bot = sampleBot()
        val finishedSixHoursAgo = now.minusSeconds(6 * 3_600)
        val lastVisitFiveMinutesAgo = now.minusSeconds(300)
        val notification = AidenBotRoutineNotification(
            id = "notif-1",
            botId = bot.id,
            botName = bot.name,
            routineId = "routine-1",
            routineName = "Morning briefing",
            status = AidenBotRoutineNotificationStatus.SUCCEEDED,
            finishedAt = finishedSixHoursAgo,
            preview = "All checks green"
        )
        val digest = AidenHomeDigestBuilder.buildDigest(
            bots = listOf(AidenHomeBotEntry("mac-1", bot, "Studio")),
            feed = listOf(AidenHomeFeedEntry("mac-1", notification)),
            now = now,
            since = cutoff
        )
        // Within 24h cutoff -> still appears in digest, even though it finished before lastVisit.
        assertEquals(1, digest.rows.size)
        assertFalse(digest.hasNewSince(lastVisitFiveMinutesAgo))
        assertTrue(digest.hasNewSince(now.minusSeconds(8 * 3_600)))

        val state = AidenHomeScreenState(now = now, greetingName = "Sam")
        assertEquals("Sam", state.greetingName)
        assertEquals(
            "Good evening, Sam",
            AidenHomeDigestBuilder.greeting(now, state.greetingName, zone = ZoneOffset.UTC)
        )
    }

    @Test
    fun homeDigestEmptyModesAndPlaceholderCyclingRespectOfflineLifecycleAndTalkBack() {
        val online = AidenHomeMachineSummary("mac-1", "Studio", isOnline = true)
        val offline = AidenHomeMachineSummary("mac-2", "Laptop", isOnline = false)

        assertEquals(
            AidenHomeDigestEmptyMode.LOADING,
            aidenHomeDigestEmptyMode(hasBots = false, isLoading = true, machines = listOf(online))
        )
        assertEquals(
            AidenHomeDigestEmptyMode.OFFLINE,
            aidenHomeDigestEmptyMode(hasBots = true, isLoading = false, machines = listOf(offline))
        )
        assertEquals(
            AidenHomeDigestEmptyMode.NO_BOTS,
            aidenHomeDigestEmptyMode(hasBots = false, isLoading = false, machines = listOf(online))
        )
        assertEquals(
            AidenHomeDigestEmptyMode.PARTIAL,
            aidenHomeDigestEmptyMode(hasBots = true, isLoading = false, machines = listOf(online, offline))
        )
        assertEquals(
            AidenHomeDigestEmptyMode.QUIET,
            aidenHomeDigestEmptyMode(hasBots = true, isLoading = false, machines = listOf(online))
        )

        assertTrue(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = 4,
                isFocused = false,
                text = "",
                reduceMotion = false,
                isResumed = true,
                isTalkBackEnabled = false
            )
        )
        assertFalse(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = 4,
                isFocused = false,
                text = "",
                reduceMotion = false,
                isResumed = false,
                isTalkBackEnabled = false
            )
        )
        assertFalse(
            AidenHomePlaceholderCycle.shouldCycle(
                promptCount = 4,
                isFocused = false,
                text = "",
                reduceMotion = false,
                isResumed = true,
                isTalkBackEnabled = true
            )
        )
    }

    // MARK: 3. Drawer Pins Store persistence and pruning

    @Test
    fun drawerPinsStorePersistsTogglesUnpinsAndPrunesRemovedInstallations() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val dir = tempFolder.newFolder("drawer-pins")
        val botPin = AidenDrawerPin.bot("mac-1", "dev-1", "bot-alpha")
        val wsPin = AidenDrawerPin.workspace("mac-2", "dev-2", "ws-beta")

        assertEquals(AidenAppRouteV3.bot("mac-1", "dev-1", "bot-alpha"), botPin.route)
        assertEquals(AidenAppRouteV3.workspace("mac-2", "dev-2", "ws-beta"), wsPin.route)

        val store = AidenDrawerPinsStore(dir, ioDispatcher = dispatcher)
        assertTrue(store.togglePin(botPin))
        assertTrue(store.togglePin(wsPin))
        assertTrue(store.isPinned(botPin))
        assertEquals(listOf(botPin, wsPin), store.pins.value)

        // Reload from disk in a fresh store instance.
        val reloaded = AidenDrawerPinsStore(dir, ioDispatcher = dispatcher)
        reloaded.awaitLoaded()
        assertEquals(listOf(botPin, wsPin), reloaded.pins.value)

        // Prune removed or re-paired installations (mac-2 removed, mac-1 kept).
        val remaining = reloaded.pruneRemovedInstallations(listOf(sampleInstallation("mac-1", "dev-1")))
        assertEquals(listOf(botPin), remaining)

        // Unpin removes the last pin cleanly.
        assertTrue(reloaded.unpin(botPin))
        assertTrue(reloaded.pins.value.isEmpty())
        assertFalse(reloaded.unpin(botPin))

        // Corrupt JSON falls back to empty without throwing.
        File(dir, AidenDrawerPinsStore.FILE_NAME).writeText("{not valid json")
        val corruptStore = AidenDrawerPinsStore(dir, ioDispatcher = dispatcher)
        corruptStore.awaitLoaded()
        assertTrue(corruptStore.pins.value.isEmpty())
    }

    // MARK: 4. Dock Recents workspace kind, Inbox support & 300ms suppression

    @Test
    fun dockRecentsFilterWorkspacesInboxAndAlignTapSuppressionTo300Ms() {
        val items = listOf(
            AidenDockRecentItem(
                id = "chat-1",
                title = "Fix build",
                subtitle = "Aiden",
                isBot = false,
                instanceId = "mac-1",
                kind = AidenDockRecentKind.CHAT,
                isRunning = true
            ),
            AidenDockRecentItem(
                id = "bot-1",
                title = "Triage Bot",
                isBot = true,
                instanceId = "mac-1",
                kind = AidenDockRecentKind.BOT,
                needsYou = true,
                botAvatar = sampleAvatar().semantic
            ),
            AidenDockRecentItem(
                id = "ws-1",
                title = "aiden-agent",
                subtitle = "main",
                isBot = false,
                instanceId = "mac-1",
                kind = AidenDockRecentKind.WORKSPACE,
                isRunning = true
            )
        )

        assertEquals(listOf("chat-1"), AidenDockRecents.forTab(AidenAppTabV3.CHATS, items).map { it.id })
        assertEquals(listOf("bot-1"), AidenDockRecents.forTab(AidenAppTabV3.BOTS, items).map { it.id })
        assertEquals(listOf("ws-1"), AidenDockRecents.forTab(AidenAppTabV3.WORKSPACES, items).map { it.id })
        // Inbox omits workspaces and puts needsYou ahead of ordinary updates.
        assertEquals(listOf("bot-1", "chat-1"), AidenDockRecents.forTab(AidenAppTabV3.INBOX, items).map { it.id })

        // Typed list with zero workspaces returns empty for WORKSPACES instead of dumping chats & Bots.
        val noWorkspaces = items.filterNot { it.isWorkspace }
        assertTrue(AidenDockRecents.forTab(AidenAppTabV3.WORKSPACES, noWorkspaces).isEmpty())

        // All four tabs support the recents popover; re-tapping CHATS while on INBOX opens INBOX recents.
        assertTrue(AidenAppTabV3.entries.all(::aidenDockRecentsPopoverEnabled))
        assertEquals(AidenAppTabV3.INBOX, aidenDockRecentsTabFor(AidenAppTabV3.CHATS, AidenAppTabV3.INBOX))
        assertEquals(AidenAppTabV3.CHATS, aidenDockRecentsTabFor(AidenAppTabV3.CHATS, AidenAppTabV3.CHATS))
        assertEquals(AidenAppTabV3.BOTS, aidenDockRecentsTabFor(AidenAppTabV3.BOTS, AidenAppTabV3.INBOX))

        // iOS-aligned 300ms suppression window.
        assertEquals(300L, AidenDockScrubbing.IOS_POST_SCRUB_TAP_SUPPRESSION_MILLIS)
        assertTrue(
            AidenDockScrubbing.shouldSuppressTap(
                nowMillis = 1299L,
                lastScrubEndedMillis = 1000L,
                windowMillis = AidenDockScrubbing.IOS_POST_SCRUB_TAP_SUPPRESSION_MILLIS
            )
        )
        assertFalse(
            AidenDockScrubbing.shouldSuppressTap(
                nowMillis = 1300L,
                lastScrubEndedMillis = 1000L,
                windowMillis = AidenDockScrubbing.IOS_POST_SCRUB_TAP_SUPPRESSION_MILLIS
            )
        )
    }

    // MARK: 5. Search avatars, Run-On power states + server glyph, Machines LIVE_VOICE

    @Test
    fun searchBotAvatarRunOnPowerStatesServerGlyphAndMachineLiveVoiceCapabilityWork() {
        val avatar = sampleAvatar(AidenBotAvatarShape.ORB, AidenBotAvatarColor.MINT)
        val botResult = AidenSearchResult.BotResult(
            botId = "bot-9",
            instanceId = "mac-1",
            machineName = "Studio",
            title = "Moss",
            subtitle = "Helper",
            purpose = "Helper",
            updatedAt = now,
            relevanceRank = AidenSearchRelevance.EXACT,
            highlightRange = 0..3,
            isOnline = true
        )
        assertEquals(avatar, aidenSearchBotAvatar(botResult, mapOf("mac-1:bot-9" to avatar)))
        assertEquals(avatar, aidenSearchBotAvatar(botResult, mapOf(botResult.key to avatar)))
        assertEquals(avatar, aidenSearchBotAvatar(botResult, mapOf("bot-9" to avatar)))
        assertNull(aidenSearchBotAvatar(botResult, emptyMap()))

        // Run-On CONNECTING, NEEDS_PAIRING, and headless server metadata.
        assertEquals(AidenRunOnPower.CONNECTING, AidenRunOnResolver.powerOf(AidenMachineStatus.CONNECTING))
        assertEquals(AidenRunOnPower.NEEDS_PAIRING, AidenRunOnResolver.powerOf(AidenMachineStatus.NEEDS_PAIRING))
        val macServer = AidenServerHost(AidenServerHost.Platform.DARWIN, AidenServerHost.Kind.SERVER)
        val linuxServer = AidenServerHost(AidenServerHost.Platform.LINUX, AidenServerHost.Kind.SERVER)
        assertEquals("Mac", AidenRunOnResolver.platformLabel(macServer, AidenRunOnCopy()))
        assertEquals("Linux", AidenRunOnResolver.platformLabel(linuxServer, AidenRunOnCopy()))

        val instConnecting = sampleInstallation("srv-1", name = "Build Mac")
        val instNeedsPairing = sampleInstallation("srv-2", name = "Linux Box")
        val rows = aidenMachineRows(
            connections = listOf(
                AidenMachineConnectionInfo(
                    installation = instConnecting,
                    status = AidenMachineStatus.CONNECTING,
                    server = AidenServer(
                        instanceId = "srv-1",
                        name = "Build Mac",
                        appVersion = "0.5.0",
                        capabilities = listOf(AidenRemoteCapability.CHAT_READ),
                        host = macServer
                    )
                ),
                AidenMachineConnectionInfo(
                    installation = instNeedsPairing,
                    status = AidenMachineStatus.NEEDS_PAIRING,
                    server = AidenServer(
                        instanceId = "srv-2",
                        name = "Linux Box",
                        appVersion = "0.5.0",
                        capabilities = listOf(AidenRemoteCapability.CHAT_READ),
                        host = linuxServer
                    )
                )
            ),
            preferences = emptyMap(),
            activeInstanceId = "srv-1"
        )
        val runOn = AidenRunOnResolver.computersFromRows(rows = rows, now = now)
        assertEquals(2, runOn.size)
        assertEquals(AidenRunOnPower.CONNECTING, runOn[0].power)
        assertEquals(AidenRunOnTone.WARNING, runOn[0].tone)
        assertTrue(runOn[0].isServer)
        assertTrue(runOn[0].canBeChosen)
        assertEquals("Mac · Connecting…", runOn[0].status)
        assertEquals("Build Mac, Aiden Server, Mac · Connecting…", runOn[0].accessibilityLabel)

        assertEquals(AidenRunOnPower.NEEDS_PAIRING, runOn[1].power)
        assertEquals(AidenRunOnTone.WARNING, runOn[1].tone)
        assertTrue(runOn[1].isServer)
        assertFalse(runOn[1].canBeChosen)
        assertEquals("Linux · Needs pairing", runOn[1].status)

        // Machines capabilities include LIVE_VOICE when negotiated.
        val withVoice = sampleInstallation(
            "mac-voice",
            capabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.LIVE_VOICE)
        )
        val withoutVoice = sampleInstallation(
            "mac-plain",
            capabilities = listOf(AidenRemoteCapability.CHAT_READ)
        )
        assertTrue(AidenMachineCapability.LIVE_VOICE in aidenMachineCapabilities(withVoice))
        assertFalse(AidenMachineCapability.LIVE_VOICE in aidenMachineCapabilities(withoutVoice))
    }
}
