package sbtbiswas.AidenOnTheGo

import androidx.compose.foundation.shape.CornerSize
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.features.shell.AIDEN_HOME_SPRITE_MAX_WIDTH
import sbtbiswas.AidenOnTheGo.features.shell.AIDEN_HOME_SPRITE_MIN_WIDTH
import sbtbiswas.AidenOnTheGo.features.shell.aidenChatsListRowShape
import sbtbiswas.AidenOnTheGo.features.shell.aidenRefreshHomeFeed
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentItemForChat
import sbtbiswas.AidenOnTheGo.intents.AidenIntentBotRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogSnapshot
import sbtbiswas.AidenOnTheGo.intents.AidenIntentChatRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentInstallationRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentWorkspaceRecord
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineNotification
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineNotificationStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenHomeFeedEntry
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesSnapshot
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationStack
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.aidenNavigationHostBackEnabled
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.aidenNavigationRailUnselectedInk
import java.io.File
import java.io.IOException
import java.time.Instant
import java.util.UUID

class AidenParityFindingsRegressionTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val now: Instant = Instant.parse("2026-12-30T00:00:00Z")

    private fun installation(instanceId: String, name: String) = AidenInstallation(
        instanceId = instanceId,
        deviceId = "device-$instanceId",
        name = name,
        endpoint = "https://$instanceId.aiden.local/api/aiden/v1",
        serverSpkiSha256 = "sha256/$instanceId",
        deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE),
        serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ, AidenRemoteCapability.CHAT_WRITE),
        createdAt = now
    )

    private fun workspace(id: String, name: String) = AidenWorkspace(
        id = id,
        name = name,
        permission = AidenWorkspacePermission.ASK,
        revision = "rev-$id"
    )

    private fun chat(id: String, workspaceId: String, title: String, secondsAgo: Long = 10L) =
        AidenChatSummary(
            id = id,
            workspaceId = workspaceId,
            title = title,
            titlePending = false,
            createdAt = now.minusSeconds(secondsAgo + 60),
            updatedAt = now.minusSeconds(secondsAgo),
            revision = "rev-$id",
            activity = AidenChatSummaryActivity.IDLE
        )

    private fun hostState(
        instanceId: String,
        name: String,
        workspaces: List<AidenWorkspace> = emptyList(),
        chats: List<AidenChatSummary> = emptyList(),
        online: Boolean = true
    ): AidenHostSummaryState {
        val inst = installation(instanceId, name)
        return AidenHostSummaryState(
            instanceId = instanceId,
            installation = inst,
            pairing = inst.pairing,
            connectionState = if (online) AidenConnectionState.CONNECTED else AidenConnectionState.OFFLINE,
            connectionIssue = null,
            serverInfo = null,
            workspaces = workspaces,
            chats = chats,
            bots = emptyList(),
            needsYouCount = 0,
            activeRunCount = 0
        )
    }

    private fun routineNotification(id: String, botName: String, routineName: String) =
        AidenBotRoutineNotification(
            id = id,
            botId = "bot-$id",
            botName = botName,
            routineId = "routine-$id",
            routineName = routineName,
            status = AidenBotRoutineNotificationStatus.SUCCEEDED,
            finishedAt = now.minusSeconds(60),
            preview = "Finished $routineName"
        )

    // --- Fix 3: Idempotent app-scoped chat send ---

    @Test
    fun idempotentChatSendReusesCreateKeyAndChatIdAcrossTimeoutsAndClearsOnSuccessOrChange() = runTest {
        val uuids = ArrayDeque(
            listOf(
                UUID.fromString("00000000-0000-0000-0000-000000000001"),
                UUID.fromString("00000000-0000-0000-0000-000000000002"),
                UUID.fromString("00000000-0000-0000-0000-000000000003"),
                UUID.fromString("00000000-0000-0000-0000-000000000004"),
                UUID.fromString("00000000-0000-0000-0000-000000000005"),
                UUID.fromString("00000000-0000-0000-0000-000000000006")
            )
        )
        val cache = AidenIdempotentChatSendCache(uuidProvider = { uuids.removeFirst() })

        val createKeys = mutableListOf<UUID>()
        val turnCalls = mutableListOf<Pair<String, UUID>>()

        // 1. Timeout during createChat caches the createKey & turnKey.
        var failed = false
        try {
            cache.send(
                draftText = "Deploy staging",
                instanceId = "studio",
                workspaceId = "ws-1",
                createChat = { key ->
                    createKeys += key
                    throw IOException("timeout during create")
                },
                startTurn = { chatId, key -> turnCalls += chatId to key }
            )
        } catch (_: IOException) {
            failed = true
        }
        assertTrue(failed)
        assertFalse(cache.isInFlight.value)
        assertNotNull(cache.currentPending())

        // 2. Retry succeeds on createChat, then times out during startTurn:
        //    must reuse the exact same createKey and cache the created chatId.
        failed = false
        try {
            cache.send(
                draftText = "Deploy staging",
                instanceId = "studio",
                workspaceId = "ws-1",
                createChat = { key ->
                    createKeys += key
                    AidenStartedChatResult(chatId = "chat-42", workspaceId = "ws-1")
                },
                startTurn = { chatId, key ->
                    turnCalls += chatId to key
                    throw IOException("timeout during startTurn")
                }
            )
        } catch (_: IOException) {
            failed = true
        }
        assertTrue(failed)
        assertEquals(2, createKeys.size)
        assertEquals("retry must reuse create idempotency key", createKeys[0], createKeys[1])
        assertEquals("chat-42", cache.currentPending()?.chatId)

        // 3. Second retry skips createChat completely and reuses chat-42 + the same turnKey.
        val result = cache.send(
            draftText = "Deploy staging",
            instanceId = "studio",
            workspaceId = "ws-1",
            createChat = { key ->
                createKeys += key
                AidenStartedChatResult(chatId = "chat-duplicate", workspaceId = "ws-1")
            },
            startTurn = { chatId, key -> turnCalls += chatId to key }
        )
        assertEquals(AidenStartedChatResult("chat-42", "ws-1"), result)
        assertEquals("createChat must not be called again after chatId was cached", 2, createKeys.size)
        assertEquals(2, turnCalls.size)
        assertEquals("chat-42", turnCalls[0].first)
        assertEquals("chat-42", turnCalls[1].first)
        assertEquals("retry must reuse turn idempotency key", turnCalls[0].second, turnCalls[1].second)
        assertNull("cache clears on success", cache.currentPending())

        // 4. Subsequent failure followed by draft/target change allocates fresh keys.
        try {
            cache.send(
                draftText = "First draft",
                instanceId = "studio",
                workspaceId = "ws-1",
                createChat = { throw IOException("fail") }
            )
        } catch (_: IOException) {}
        val firstDraftKey = cache.currentPending()?.createKey
        assertNotNull(firstDraftKey)

        cache.clearIfMismatch(draftText = "Edited draft", instanceId = "studio")
        assertNull("changing draft clears cached pending keys", cache.currentPending())

        try {
            cache.send(
                draftText = "Edited draft",
                instanceId = "studio",
                workspaceId = "ws-1",
                createChat = { throw IOException("fail") }
            )
        } catch (_: IOException) {}
        val editedDraftKey = cache.currentPending()?.createKey
        assertNotNull(editedDraftKey)
        assertNotEquals(firstDraftKey, editedDraftKey)

        cache.clearIfMismatch(draftText = "Edited draft", instanceId = "laptop")
        assertNull("changing target machine clears cached pending keys", cache.currentPending())
    }

    @Test
    fun appScopedSendCompletesStartTurnEvenWhenScreenScopeIsCancelledMidFlight() = runTest {
        val appScope = CoroutineScope(coroutineContext + SupervisorJob())
        val screenScope = CoroutineScope(coroutineContext + SupervisorJob())
        val cache = AidenIdempotentChatSendCache()
        val createStarted = CompletableDeferred<Unit>()
        val allowCreateFinish = CompletableDeferred<Unit>()
        var turnStartedForChat: String? = null

        val sendJob = appScope.launch {
            cache.send(
                draftText = "Run nightly build",
                instanceId = "studio",
                workspaceId = "ws-1",
                createChat = {
                    createStarted.complete(Unit)
                    allowCreateFinish.await()
                    AidenStartedChatResult("chat-99", "ws-1")
                },
                startTurn = { chatId, _ ->
                    turnStartedForChat = chatId
                }
            )
        }

        createStarted.await()
        // Simulate leaving Home mid-send: screenScope is cancelled while appScope continues.
        screenScope.cancel()
        allowCreateFinish.complete(Unit)
        sendJob.join()

        assertEquals("chat-99", turnStartedForChat)
        assertNull(cache.currentPending())
        appScope.cancel()
    }

    // --- Fix 4: Stop FGS on ON_STOP & clear shortcut catalog on unpair ---

    @Test
    fun activeRunServiceCountStopsWhenAppMovesToBackground() {
        assertEquals(3, aidenActiveRunServiceCount(activeRuns = 3, liveUpdatesEnabled = true, appInForeground = true))
        assertEquals(0, aidenActiveRunServiceCount(activeRuns = 3, liveUpdatesEnabled = true, appInForeground = false))
        assertEquals(0, aidenActiveRunServiceCount(activeRuns = 3, liveUpdatesEnabled = false, appInForeground = true))
        assertEquals(0, aidenActiveRunServiceCount(activeRuns = 0, liveUpdatesEnabled = true, appInForeground = true))
    }

    @Test
    fun shortcutCatalogClearsPersistedEntriesWhenLastHostIsRemoved() {
        val sink = InMemoryShortcutCatalogSink()
        val host = hostState(
            instanceId = "studio",
            name = "Studio Mac",
            workspaces = listOf(workspace("ws-1", "Aiden")),
            chats = listOf(chat("c-1", "ws-1", "Confidential payroll"))
        )

        val populatedSpecs = aidenSyncShortcutCatalog(
            catalogStore = sink,
            hostStates = listOf(host),
            activeInstallationId = "studio",
            archivedWorkspaceIdsByInstance = emptyMap(),
            redactSensitive = false,
            chatFallbackLabel = "Chat",
            botFallbackLabel = "Bot"
        )
        assertTrue(populatedSpecs.isNotEmpty())
        assertEquals(1, sink.load().recentChats.size)
        assertEquals("Confidential payroll", sink.load().recentChats.single().title)

        // Removing the last paired host must wipe the persisted catalog so stale titles never linger.
        val clearedSpecs = aidenSyncShortcutCatalog(
            catalogStore = sink,
            hostStates = emptyList(),
            activeInstallationId = null,
            archivedWorkspaceIdsByInstance = emptyMap(),
            redactSensitive = false,
            chatFallbackLabel = "Chat",
            botFallbackLabel = "Bot"
        )
        assertTrue(clearedSpecs.isEmpty())
        val snapshot = sink.load()
        assertTrue(snapshot.installations.isEmpty())
        assertTrue(snapshot.workspaces.isEmpty())
        assertTrue(snapshot.recentChats.isEmpty())
        assertTrue(snapshot.bots.isEmpty())
        assertNull(snapshot.activeInstallationId)
    }

    // --- Fix 6: Navigation Rail unselected label contrast ---

    @Test
    fun navigationRailUnselectedInkClearsWcagAaOnEveryPresetIncludingAidenSlateAndMossLight() {
        val fixedPresets = AidenThemePresetID.entries.filterNot { it.isDynamic }
        for (preset in fixedPresets) {
            for (isDark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)
                val ink = aidenNavigationRailUnselectedInk(palette)
                val ratio = AidenPalette.contrastRatio(ink, palette.sidebar)
                assertTrue(
                    "$preset ${if (isDark) "dark" else "light"} rail contrast was $ratio (< 4.5)",
                    ratio >= 4.5f
                )
            }
        }
    }

    // --- Fix 7: Home Bot sprite tile width bounds ---

    @Test
    fun homeSpriteWidthBoundsKeepLongNamesFromSqueezingNeighbors() {
        assertEquals(64.dp, AIDEN_HOME_SPRITE_MIN_WIDTH)
        assertEquals(88.dp, AIDEN_HOME_SPRITE_MAX_WIDTH)
        assertTrue(AIDEN_HOME_SPRITE_MAX_WIDTH > AIDEN_HOME_SPRITE_MIN_WIDTH)
    }

    // --- Fix 8: Tablet Back closes drawer before popping detail pane ---

    @Test
    fun navigationHostBackIsDisabledWhileDrawerIsRevealed() {
        assertFalse(aidenNavigationHostBackEnabled(backEnabled = false, canPop = true))
        assertFalse(aidenNavigationHostBackEnabled(backEnabled = false, canPop = false))
        assertTrue(aidenNavigationHostBackEnabled(backEnabled = true, canPop = true))
        assertFalse(aidenNavigationHostBackEnabled(backEnabled = true, canPop = false))
    }

    // --- Fix 9: Preserve prior digest entries on failed feed fetch ---

    @Test
    fun homeFeedRefreshPreservesCachedEntriesForFailedHostsWhileUpdatingSucceededHosts() = runTest {
        val priorStudio = AidenHomeFeedEntry("studio", routineNotification("n1", "Scout", "Morning check"))
        val priorLaptop = AidenHomeFeedEntry("laptop", routineNotification("n2", "Builder", "Nightly tests"))
        val freshStudioNotif = routineNotification("n3", "Scout", "Afternoon check")

        val merged = aidenRefreshHomeFeed(
            previousFeed = listOf(priorStudio, priorLaptop),
            targets = listOf(
                "studio" to suspend { listOf(freshStudioNotif) },
                "laptop" to suspend { throw IOException("network flake") }
            )
        )

        assertEquals(2, merged.size)
        assertEquals(AidenHomeFeedEntry("studio", freshStudioNotif), merged[0])
        assertEquals("failed host must retain its previously cached digest", priorLaptop, merged[1])

        // Removed hosts are pruned when no longer in targets.
        val pruned = aidenRefreshHomeFeed(
            previousFeed = merged,
            targets = listOf("studio" to suspend { throw IOException("offline") })
        )
        assertEquals(listOf(AidenHomeFeedEntry("studio", freshStudioNotif)), pruned)
    }

    @Test
    fun homeFeedRefreshRethrowsCancellation() = runTest {
        var cancelled = false
        try {
            aidenRefreshHomeFeed(
                previousFeed = emptyList(),
                targets = listOf("studio" to suspend { throw CancellationException("cancelled") })
            )
        } catch (_: CancellationException) {
            cancelled = true
        }
        assertTrue(cancelled)
    }

    // --- Fix 10: Individual lazy items grouped card shape ---

    @Test
    fun chatsListRowShapeRoundsOuterCornersOnly() {
        val rounded = CornerSize(16.dp)
        val square = CornerSize(0.dp)

        val single = aidenChatsListRowShape(index = 0, count = 1)
        assertEquals(rounded, single.topStart)
        assertEquals(rounded, single.topEnd)
        assertEquals(rounded, single.bottomStart)
        assertEquals(rounded, single.bottomEnd)

        val first = aidenChatsListRowShape(index = 0, count = 3)
        assertEquals(rounded, first.topStart)
        assertEquals(rounded, first.topEnd)
        assertEquals(square, first.bottomStart)
        assertEquals(square, first.bottomEnd)

        val middle = aidenChatsListRowShape(index = 1, count = 3)
        assertEquals(square, middle.topStart)
        assertEquals(square, middle.topEnd)
        assertEquals(square, middle.bottomStart)
        assertEquals(square, middle.bottomEnd)

        val last = aidenChatsListRowShape(index = 2, count = 3)
        assertEquals(square, last.topStart)
        assertEquals(square, last.topEnd)
        assertEquals(rounded, last.bottomStart)
        assertEquals(rounded, last.bottomEnd)
    }

    // --- Fix 11: Tablet LiveVoice push, active-host WorkspaceDetail, drawer archived filter ---

    @Test
    fun pushingLiveVoicePreservesUnderlyingDetailScreenOnTabletStack() {
        val detail = AidenScreen.ChatDetail("chat-1")
        val withLiveVoice = AidenNavigationStack.Root
            .push(detail)
            .push(AidenScreen.LiveVoice(instanceId = "studio", autoStart = true))

        assertTrue(withLiveVoice.current is AidenScreen.LiveVoice)
        val afterDismiss = withLiveVoice.pop()
        assertNotNull(afterDismiss)
        assertEquals("dismissing Live Voice must return to the open detail pane", detail, afterDismiss!!.current)
    }

    @Test
    fun workspaceDetailResolutionMatchesOnlyActiveHostAndNeverFallsBackToOtherHostsOrRawId() {
        val studioWs = workspace("ws-studio", "Studio App")
        val laptopWs = workspace("ws-laptop", "Laptop Docs")
        val hosts = listOf(
            hostState("studio", "Studio Mac", workspaces = listOf(studioWs)),
            hostState("laptop", "MacBook Pro", workspaces = listOf(laptopWs))
        )

        // Matches active host's workspace.
        assertEquals(
            studioWs,
            aidenResolveActiveHostWorkspace(
                workspaceId = "ws-studio",
                activeInstallationId = "studio",
                coordinatorActiveInstanceId = "studio",
                coordinatorWorkspaces = listOf(studioWs),
                hostStates = hosts
            )
        )

        // Must NOT return laptop's workspace when studio is active.
        assertNull(
            aidenResolveActiveHostWorkspace(
                workspaceId = "ws-laptop",
                activeInstallationId = "studio",
                coordinatorActiveInstanceId = "studio",
                coordinatorWorkspaces = listOf(studioWs),
                hostStates = hosts
            )
        )

        // Must NOT use stale coordinatorWorkspaces belonging to a different host.
        assertNull(
            aidenResolveActiveHostWorkspace(
                workspaceId = "ws-studio",
                activeInstallationId = "laptop",
                coordinatorActiveInstanceId = "studio",
                coordinatorWorkspaces = listOf(studioWs),
                hostStates = hosts
            )
        )

        // Missing workspace returns null (never fabricates raw-ID workspace).
        assertNull(
            aidenResolveActiveHostWorkspace(
                workspaceId = "raw-unknown-id",
                activeInstallationId = "studio",
                coordinatorActiveInstanceId = "studio",
                coordinatorWorkspaces = listOf(studioWs),
                hostStates = hosts
            )
        )
    }

    @Test
    fun drawerRecentsFilterOutArchivedWorkspaceChatsFromLiveAndPersistedEntries() {
        val studioHost = hostState(
            instanceId = "studio",
            name = "Studio Mac",
            workspaces = listOf(workspace("ws-open", "Open"), workspace("ws-arch", "Archived")),
            chats = listOf(
                chat("c-open", "ws-open", "Active chat", secondsAgo = 5),
                chat("c-arch", "ws-arch", "Secret archived chat", secondsAgo = 1)
            )
        )
        val laptopHost = hostState(
            instanceId = "laptop",
            name = "MacBook Pro",
            workspaces = listOf(workspace("ws-arch", "Same Id Unarchived On Laptop")),
            chats = listOf(
                chat("c-laptop", "ws-arch", "Laptop chat", secondsAgo = 2)
            )
        )
        val stalePersistedArchived = aidenShellRecentItemForChat(
            instanceId = "studio",
            deviceId = "device-studio",
            machineName = "Studio Mac",
            chatId = "c-arch",
            title = "Secret archived chat",
            workspaceName = "Archived"
        )

        val recents = aidenBuildDrawerRecents(
            hostStates = listOf(studioHost, laptopHost),
            machinePreferences = AidenMachinePreferencesSnapshot(),
            archivedWorkspaceIdsByInstance = mapOf("studio" to setOf("ws-arch")),
            persistedRecents = listOf(stalePersistedArchived)
        )

        val titles = recents.map { it.title }
        assertTrue(titles.contains("Active chat"))
        assertTrue(titles.contains("Laptop chat"))
        assertFalse("archived workspace chat must not appear in drawer recents", titles.contains("Secret archived chat"))
    }

    // --- Fix 12: Atomic appearance file write ---

    @Test
    fun appearanceStoreWritesAtomicallyWithoutLeavingTempFilesBehind() {
        val dir = tempFolder.newFolder("atomic-appearance")
        val store = AidenAppearanceStore(dir)

        store.updateMode(AidenAppearanceMode.DARK)
        store.updatePreset(AidenThemePresetID.MOSS)
        store.updateContrast(68)

        val target = File(dir, "appearance_config.json")
        assertTrue(target.exists())
        val leftoverTemps = dir.listFiles().orEmpty().filter { it.name.endsWith(".tmp") }
        assertTrue("atomic save must not leave temp files behind: $leftoverTemps", leftoverTemps.isEmpty())

        val reloaded = AidenAppearanceStore(dir).config.value
        assertEquals(AidenAppearanceMode.DARK, reloaded.mode)
        assertEquals(AidenThemePresetID.MOSS, reloaded.preset)
        assertEquals(68, reloaded.contrast)
    }

    private class InMemoryShortcutCatalogSink : AidenShortcutCatalogSink {
        private var snapshot = AidenIntentCatalogSnapshot()

        override fun update(
            installations: List<AidenIntentInstallationRecord>,
            activeInstallationId: String?,
            workspaces: List<AidenIntentWorkspaceRecord>,
            forInstanceId: String?,
            recentChats: List<AidenIntentChatRecord>?,
            bots: List<AidenIntentBotRecord>?,
            archivedWorkspaceIdsByInstance: Map<String, List<String>>?
        ) {
            val validIds = installations.mapTo(HashSet()) { it.id }
            val retainedWorkspaces = snapshot.workspaces.filter {
                it.instanceId != forInstanceId && it.instanceId in validIds
            }
            val retainedChats = snapshot.recentChats.filter {
                it.instanceId != forInstanceId && it.instanceId in validIds
            }
            val retainedBots = snapshot.bots.filter {
                it.instanceId != forInstanceId && it.instanceId in validIds
            }
            snapshot = AidenIntentCatalogSnapshot(
                installations = installations,
                workspaces = retainedWorkspaces + workspaces.filter { it.instanceId in validIds },
                activeInstallationId = activeInstallationId?.takeIf { it in validIds },
                recentChats = if (recentChats == null) retainedChats else retainedChats + recentChats.filter { it.instanceId in validIds },
                bots = if (bots == null) retainedBots else retainedBots + bots.filter { it.instanceId in validIds },
                archivedWorkspaceIdsByInstance = archivedWorkspaceIdsByInstance.orEmpty().filterKeys { it in validIds }
            )
        }

        override fun load(): AidenIntentCatalogSnapshot = snapshot
    }
}
