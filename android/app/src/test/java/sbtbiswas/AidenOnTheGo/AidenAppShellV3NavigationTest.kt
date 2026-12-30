package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.unit.dp
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatsSegment
import sbtbiswas.AidenOnTheGo.features.shell.AidenShellConversationTarget
import sbtbiswas.AidenOnTheGo.features.shell.AidenShellV3Content
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxStore
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellCatchUpEntry
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellDrawerPinRows
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellInboxTarget
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellLiveVoiceTargetId
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentItemForBot
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentItemForChat
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentItemForWorkspace
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentTarget
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellSwitchActiveInstallation
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellV3Content
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellV3Destination
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentKind
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPin
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxHostInput
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxRowState
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.ListDetail
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.Single
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationStack
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.aidenNavigationScene
import sbtbiswas.AidenOnTheGo.navigation.supportsSplitView
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayout
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass
import java.time.Instant

@OptIn(ExperimentalCoroutinesApi::class)
class AidenAppShellV3NavigationTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val now: Instant = Instant.parse("2026-12-29T12:00:00Z")

    @Test
    fun machineDetailDecodeRejectsUnsafeIdsAndAcceptsValidOnes() {
        val root = AidenNavigationStack.Root
        for (id in listOf("", "   ", "a|b", "../etc", "a".repeat(161))) {
            assertEquals(
                "$id should be rejected",
                root,
                AidenNavigationStack.decode(listOf("machine|$id"))
            )
        }
        for (id in listOf("mac-1", "studio.local:0_a-B")) {
            assertEquals(
                root.push(AidenScreen.MachineDetail(id)),
                AidenNavigationStack.decode(listOf("machine|$id"))
            )
        }
    }

    @Test
    fun pairingMembershipChangesOnlyRefreshForAddedOrRepairedPairings() {
        val base = listOf(
            installation("studio", "device-studio", "Studio Mac"),
            installation("laptop", "device-laptop", "MacBook Pro")
        )
        val initial = aidenPairingMembershipChange(null, base.map { it.pairing })
        assertTrue(initial.isInitial)
        assertEquals(setOf("studio", "laptop"), initial.validInstanceIds)
        assertEquals(setOf("studio", "laptop"), initial.addedInstanceIds.toSet())
        assertTrue(initial.removedInstanceIds.isEmpty())

        val metadataUpdated = base.map {
            it.copy(name = "Renamed", lastConnectedAt = now.plusSeconds(30))
        }.map { it.pairing }
        val metadataChange = aidenPairingMembershipChange(base.map { it.pairing }, metadataUpdated)
        assertFalse(metadataChange.isInitial)
        assertTrue(metadataChange.addedInstanceIds.isEmpty())
        assertTrue(metadataChange.removedInstanceIds.isEmpty())

        val withAdded = base + installation("mini", "device-mini", "Mac mini")
        val addedChange = aidenPairingMembershipChange(
            base.map { it.pairing },
            withAdded.map { it.pairing }
        )
        assertEquals(listOf("mini"), addedChange.addedInstanceIds)
        assertTrue(addedChange.removedInstanceIds.isEmpty())

        val repaired = base.map {
            if (it.id == "studio") it.copy(createdAt = now.plusSeconds(10)) else it
        }
        val repairedChange = aidenPairingMembershipChange(
            base.map { it.pairing },
            repaired.map { it.pairing }
        )
        assertEquals(listOf("studio"), repairedChange.addedInstanceIds)
        assertTrue(repairedChange.removedInstanceIds.isEmpty())
        assertEquals(setOf("studio", "laptop"), repairedChange.validInstanceIds)

        val removed = listOf(base.first())
        val removedChange = aidenPairingMembershipChange(
            base.map { it.pairing },
            removed.map { it.pairing }
        )
        assertTrue(removedChange.addedInstanceIds.isEmpty())
        assertEquals(setOf("laptop"), removedChange.removedInstanceIds)
    }

    @Test
    fun workspaceDetailDecodeRejectsUnsafeIdsAndRoundTripsValidOnes() {
        val root = AidenNavigationStack.Root
        for (id in listOf("", "   ", "a|b", "../etc", "a".repeat(161))) {
            assertEquals(
                "$id should be rejected",
                root,
                AidenNavigationStack.decode(listOf("workspace|$id"))
            )
        }
        for (id in listOf("ws-1", "workspace.local:0_a-B")) {
            val stack = root.push(AidenScreen.WorkspaceDetail(id))
            assertEquals("workspace|$id", stack.current.stateKey)
            assertEquals(stack, AidenNavigationStack.decode(stack.encode()))
        }
    }

    @Test
    fun newV3ScreensRoundTripThroughEncodeAndDecode() {
        val screens = listOf(
            AidenScreen.WorkspaceDetail("ws-1") to "workspace|ws-1",
            AidenScreen.Search to "search",
            AidenScreen.Machines to "machines",
            AidenScreen.MachineDetail("mac-1") to "machine|mac-1",
            AidenScreen.ScheduledTasks to "scheduled",
            AidenScreen.CatchUpFinished to "catch-up-finished"
        )
        val root = AidenNavigationStack.Root
        for ((screen, token) in screens) {
            val stack = root.push(screen)
            assertEquals(token, stack.current.stateKey)
            val restored = AidenNavigationStack.decode(stack.encode())
            assertEquals(stack, restored)
            assertEquals(screen, restored.current)
            assertEquals(AidenScreen.ProductShell, restored.pop()!!.current)
        }
        val restored = AidenNavigationStack.decode(listOf("machine|mac-2"))
        assertEquals(root.push(AidenScreen.MachineDetail("mac-2")), restored)
    }

    @Test
    fun newDestinationsSplitOnExpandedWindowsAndFoldablesWhileSearchStaysFullWindow() {
        val expanded = AidenAdaptiveLayout.forWidth(1000.dp)
        val foldable = AidenAdaptiveLayout.forWidth(720.dp, hasVerticalHinge = true)
        val splitDestinations = listOf(
            AidenScreen.WorkspaceDetail("ws-1"),
            AidenScreen.Machines,
            AidenScreen.MachineDetail("mac-1"),
            AidenScreen.ScheduledTasks,
            AidenScreen.CatchUpFinished
        )
        for (destination in splitDestinations) {
            assertTrue("$destination splits", destination.supportsSplitView())
            val stack = AidenNavigationStack.Root.push(destination)
            assertEquals(ListDetail(destination), aidenNavigationScene(stack, AidenWindowWidthClass.Expanded))
            assertEquals(ListDetail(destination), aidenNavigationScene(stack, expanded))
            assertEquals(
                ListDetail(destination),
                aidenNavigationScene(stack, AidenWindowWidthClass.Medium, hasVerticalHinge = true)
            )
            assertEquals(ListDetail(destination), aidenNavigationScene(stack, foldable))
            assertEquals(
                Single(destination),
                aidenNavigationScene(stack, AidenWindowWidthClass.Compact)
            )
            assertEquals(
                Single(destination),
                aidenNavigationScene(stack, AidenWindowWidthClass.Medium)
            )
        }

        for (fullWindow in listOf(AidenScreen.Search, AidenScreen.PairDesktop)) {
            assertFalse("$fullWindow covers the window", fullWindow.supportsSplitView())
            assertEquals(
                Single(fullWindow),
                aidenNavigationScene(AidenNavigationStack.Root.push(fullWindow), AidenWindowWidthClass.Expanded)
            )
        }
    }

    @Test
    fun crossHostTargetsCarryTheirInstanceAndRecentDestinationsRoundTrip() {
        val chatEntry = inboxEntry("studio", "chat-1", isBot = false)
        val botEntry = inboxEntry("laptop", "bot-1", isBot = true)
        assertEquals(
            AidenShellConversationTarget.Chat("studio", "chat-1"),
            aidenShellInboxTarget(chatEntry)
        )
        assertEquals(
            AidenShellConversationTarget.Bot("laptop", "bot-1"),
            aidenShellInboxTarget(botEntry)
        )

        val chatItem = aidenShellRecentItemForChat(
            instanceId = "studio",
            deviceId = "device-studio",
            machineName = "Studio Mac",
            chatId = "chat-1",
            title = "Deploy",
            workspaceName = "Aiden"
        )
        val botItem = aidenShellRecentItemForBot(
            instanceId = "laptop",
            deviceId = "device-laptop",
            machineName = "MacBook Pro",
            botId = "bot-1",
            title = "Scout"
        )
        assertEquals(AidenShellConversationTarget.Chat("studio", "chat-1"), aidenShellRecentTarget(chatItem))
        assertEquals(AidenShellConversationTarget.Bot("laptop", "bot-1"), aidenShellRecentTarget(botItem))
        assertNull(aidenShellRecentTarget(chatItem.copy(id = "not-a-host-scoped-id")))

        val awkwardChat = aidenShellRecentItemForChat(
            instanceId = "studio",
            deviceId = "device|2",
            machineName = "Studio Mac",
            chatId = "chat|α🚀",
            title = "Unicode",
            workspaceName = "Aiden"
        )
        val awkwardBot = aidenShellRecentItemForBot(
            instanceId = "laptop",
            deviceId = "device|β",
            machineName = "MacBook Pro",
            botId = "bot|γ",
            title = "Scout"
        )
        assertEquals(
            AidenShellConversationTarget.Chat("studio", "chat|α🚀"),
            aidenShellRecentTarget(awkwardChat)
        )
        assertEquals(
            AidenShellConversationTarget.Bot("laptop", "bot|γ"),
            aidenShellRecentTarget(awkwardBot)
        )

        val workspaceItem = aidenShellRecentItemForWorkspace(
            instanceId = "studio",
            deviceId = "device-studio",
            machineName = "Studio Mac",
            workspaceId = "ws-1",
            title = "Aiden",
            subtitle = "main"
        )
        assertEquals(AidenDockRecentKind.WORKSPACE, workspaceItem.resolvedKind)
        assertEquals(
            AidenShellConversationTarget.Workspace("studio", "ws-1"),
            aidenShellRecentTarget(workspaceItem)
        )
        assertEquals(
            listOf(workspaceItem),
            AidenDockRecents.forTab(
                AidenAppTabV3.WORKSPACES,
                listOf(chatItem, botItem, workspaceItem)
            )
        )
    }

    @Test
    fun homeLiveVoiceTargetPrefersRunOnComputerOverActiveInstallation() {
        assertEquals(
            "run-on-mac",
            aidenShellLiveVoiceTargetId(runOnMachineId = "run-on-mac", activeInstallationId = "active-mac")
        )
        assertEquals(
            "active-mac",
            aidenShellLiveVoiceTargetId(runOnMachineId = null, activeInstallationId = "active-mac")
        )
        assertNull(aidenShellLiveVoiceTargetId(runOnMachineId = null, activeInstallationId = null))
    }

    @Test
    fun drawerPinRowsResolveBotsWorkspacesAndDropStalePairings() {
        val studio = installation("studio", "device-studio", "Studio Mac")
        val avatar = AidenBotAvatarView(
            semantic = AidenBotSemanticAvatar.Recipe(
                AidenBotAvatarRecipe(
                    shape = AidenBotAvatarShape.ORB,
                    color = AidenBotAvatarColor.SKY
                )
            )
        )
        val bot = AidenBotSummary(
            id = "bot-1",
            name = "Scout",
            purpose = "Checks builds",
            avatar = avatar,
            health = AidenBotHealth.READY,
            sessionState = AidenBotSessionState.IDLE,
            createdAt = now,
            updatedAt = now,
            revision = "rev-1",
            needsYou = true
        )
        val workspace = AidenWorkspace(
            id = "ws-1",
            name = "Aiden",
            permission = AidenWorkspacePermission.FULL,
            updatedAt = now,
            revision = "rev-ws"
        )
        val hostState = AidenHostSummaryState(
            instanceId = "studio",
            installation = studio,
            pairing = studio.pairing,
            connectionState = AidenConnectionState.CONNECTED,
            connectionIssue = null,
            serverInfo = null,
            workspaces = listOf(workspace),
            chats = emptyList(),
            bots = listOf(bot),
            needsYouCount = 1,
            activeRunCount = 0
        )
        val pins = listOf(
            AidenDrawerPin.bot("studio", "device-studio", "bot-1"),
            AidenDrawerPin.workspace("studio", "device-studio", "ws-1"),
            AidenDrawerPin.workspace("studio", "old-device", "ws-stale")
        )

        val rows = aidenShellDrawerPinRows(pins, listOf(hostState))
        assertEquals(2, rows.size)
        assertEquals("Scout", rows[0].name)
        assertEquals(avatar, rows[0].botAvatar)
        assertTrue(rows[0].needsYou)
        assertTrue(rows[0].isOnline)
        assertEquals("Aiden", rows[1].name)
        assertNull(rows[1].botAvatar)
        assertFalse(rows[1].needsYou)
    }

    @Test
    fun switchingActiveInstallationOnlySwitchesWhenNeeded() {
        val store = AidenInstallationStore(tempFolder.root, InMemoryAidenSecureStore())
        addInstallation(store, "studio", "device-studio", "Studio Mac")
        addInstallation(store, "laptop", "device-laptop", "MacBook Pro")
        assertEquals("laptop", store.activeInstallationId.value)

        assertFalse(aidenShellSwitchActiveInstallation(store, "laptop"))
        assertEquals("laptop", store.activeInstallationId.value)

        assertTrue(aidenShellSwitchActiveInstallation(store, "studio"))
        assertEquals("studio", store.activeInstallationId.value)
    }

    @Test
    fun catchUpHelpersStartAdvanceAndFinishAcrossHosts() = runTest {
        val store = AidenUnifiedInboxStore(
            scope = backgroundScope,
            now = { now }
        )
        val host = AidenUnifiedInboxHostInput(
            instanceId = "studio",
            deviceId = "device-studio",
            machineName = "Studio Mac",
            isOnline = true,
            chats = listOf(
                needsYouChat("chat-1", now.minusSeconds(60)),
                needsYouChat("chat-2", now.minusSeconds(10))
            ),
            workspaces = listOf(
                AidenWorkspace(
                    id = "ws-main",
                    name = "Aiden",
                    permission = AidenWorkspacePermission.FULL,
                    updatedAt = now,
                    revision = "rev_ws_main"
                )
            )
        )
        store.setHosts(listOf(host))
        assertEquals(AidenInboxSegment.NEEDS_YOU, store.state.value.segment)
        assertEquals(2, store.state.value.needsYouCount)

        val first = aidenShellCatchUpEntry(store, advance = false)
        val second = aidenShellCatchUpEntry(store, advance = true)
        assertNotNull(first)
        assertNotNull(second)
        assertTrue(first!!.id != second!!.id)
        assertEquals("studio", first.instanceId)
        assertEquals("studio", second.instanceId)
        assertNotNull(store.state.value.catchUpCurrent)

        val done = aidenShellCatchUpEntry(store, advance = true)
        assertNull(done)
        assertNull(store.state.value.catchUpQueue)
        assertNotNull(store.state.value.catchUpEnding)
    }

    @Test
    fun unpairedShellAlwaysShowsCalmHomeAndPairedTabsMapToTheirContent() {
        val inboxDestination = aidenShellV3Destination(AidenAppTabV3.INBOX, AidenChatsSegment.ALL)
        assertEquals(AidenAppTabV3.CHATS, inboxDestination.tab)
        assertEquals(AidenChatsSegment.INBOX, inboxDestination.chatsSegment)
        assertEquals(
            AidenShellV3Content.UnpairedHome,
            aidenShellV3Content(
                emptyList(),
                aidenShellV3Destination(AidenAppTabV3.CHATS, AidenChatsSegment.HOME)
            )
        )
        assertEquals(AidenShellV3Content.Inbox, aidenShellV3Content(emptyList(), inboxDestination))
        assertEquals(
            AidenShellV3Content.AllChats,
            aidenShellV3Content(
                emptyList(),
                aidenShellV3Destination(AidenAppTabV3.CHATS, AidenChatsSegment.ALL)
            )
        )
        assertEquals(
            AidenShellV3Content.Bots,
            aidenShellV3Content(
                emptyList(),
                aidenShellV3Destination(AidenAppTabV3.BOTS, AidenChatsSegment.HOME)
            )
        )
        assertEquals(
            AidenShellV3Content.Workspaces,
            aidenShellV3Content(
                emptyList(),
                aidenShellV3Destination(AidenAppTabV3.WORKSPACES, AidenChatsSegment.HOME)
            )
        )

        val installations = listOf(installation("studio", "device-studio", "Studio Mac"))
        assertEquals(
            AidenShellV3Content.Home,
            aidenShellV3Content(installations, aidenShellV3Destination(AidenAppTabV3.CHATS, AidenChatsSegment.HOME))
        )
        assertEquals(
            AidenShellV3Content.Inbox,
            aidenShellV3Content(installations, inboxDestination)
        )
        assertEquals(
            AidenShellV3Content.AllChats,
            aidenShellV3Content(installations, aidenShellV3Destination(AidenAppTabV3.CHATS, AidenChatsSegment.ALL))
        )
        assertEquals(
            AidenShellV3Content.Bots,
            aidenShellV3Content(installations, aidenShellV3Destination(AidenAppTabV3.BOTS, AidenChatsSegment.HOME))
        )
        assertEquals(
            AidenShellV3Content.Workspaces,
            aidenShellV3Content(installations, aidenShellV3Destination(AidenAppTabV3.WORKSPACES, AidenChatsSegment.HOME))
        )
    }

    private fun addInstallation(
        store: AidenInstallationStore,
        instanceId: String,
        deviceId: String,
        displayName: String
    ): AidenInstallation = store.addInstallation(
        AidenPairingExchange(
            instanceId = instanceId,
            deviceId = deviceId,
            credential = "secret-$instanceId",
            capabilities = listOf(
                AidenRemoteCapability.SERVER_READ,
                AidenRemoteCapability.CHAT_READ,
                AidenRemoteCapability.WORKSPACE_READ
            ),
            endpoint = "https://$instanceId.example/api/aiden/v1",
            serverSpkiSha256 = "sha256/test-$instanceId",
            displayName = displayName
        ),
        trust = null
    )

    private fun installation(instanceId: String, deviceId: String, name: String): AidenInstallation =
        AidenInstallation(
            instanceId = instanceId,
            deviceId = deviceId,
            name = name,
            endpoint = "https://$instanceId.example/api/aiden/v1",
            serverSpkiSha256 = "sha256/test-$instanceId",
            deviceCapabilities = emptyList(),
            serverCapabilities = emptyList(),
            createdAt = now
        )

    private fun needsYouChat(id: String, updatedAt: Instant): AidenChatSummary = AidenChatSummary(
        id = id,
        workspaceId = "ws-main",
        title = "Chat $id",
        titlePending = false,
        createdAt = updatedAt.minusSeconds(120),
        updatedAt = updatedAt,
        revision = "rev_$id",
        activity = AidenChatSummaryActivity.ACTIVE,
        rowStateWire = "needs_approval",
        unread = false,
        lastRunFailed = false,
        attentionSince = updatedAt,
        runStartedAt = null,
        lastAssistantAt = updatedAt,
        pinnedAt = null,
        doneAt = null,
        snoozedUntil = null
    )

    private fun inboxEntry(instanceId: String, id: String, isBot: Boolean): AidenUnifiedInboxEntry =
        AidenUnifiedInboxEntry(
            instanceId = instanceId,
            deviceId = "device-$instanceId",
            machineName = "Machine $instanceId",
            showsMachineBadge = true,
            id = id,
            title = "Title $id",
            subtitle = "",
            workspaceName = null,
            botSummary = null,
            isBot = isBot,
            rowState = AidenUnifiedInboxRowState.NEEDS_APPROVAL,
            updatedAt = now,
            unread = false,
            pinned = false,
            snoozedUntil = null,
            doneAt = null
        )
}
