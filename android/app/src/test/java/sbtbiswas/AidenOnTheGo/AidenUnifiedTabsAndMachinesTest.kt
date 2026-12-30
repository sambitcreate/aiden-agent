package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.features.shell.AidenBotsAvailability
import sbtbiswas.AidenOnTheGo.features.shell.AidenBotsAvailabilityReason
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatBadgeKind
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatBadgeTone
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatBadges
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatsProjection
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatsSegment
import sbtbiswas.AidenOnTheGo.features.shell.AidenEndpointType
import sbtbiswas.AidenOnTheGo.features.shell.AidenHostObjectId
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineConnectionInfo
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineDetailFacts
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineEditDraft
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineFactKind
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineLabel
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineLook
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineRoster
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineStatus
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedBotMachine
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedBotsProjection
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedChatHost
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedMachineFilter
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedWorkspaceExtra
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedWorkspacesMachine
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedWorkspacesProjection
import sbtbiswas.AidenOnTheGo.features.shell.AidenWorkspacesScope
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shell.aidenBotsSubtitle
import sbtbiswas.AidenOnTheGo.features.shell.aidenEndpointType
import sbtbiswas.AidenOnTheGo.features.shell.aidenLastConnectionAgo
import sbtbiswas.AidenOnTheGo.features.shell.aidenMachineRows
import sbtbiswas.AidenOnTheGo.features.shell.aidenWorkspaceRowSubtitle
import sbtbiswas.AidenOnTheGo.features.shell.tabExplanationRes
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationItem
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationActivityState
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotLastTurnEnd
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceGitSummary
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import kotlinx.coroutines.runBlocking
import java.time.Instant

class AidenUnifiedTabsAndMachinesTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val now = Instant.parse("2026-12-29T12:00:00Z")

    private val defaultCapabilities = listOf(
        AidenRemoteCapability.CHAT_READ,
        AidenRemoteCapability.CHAT_WRITE,
        AidenRemoteCapability.WORKSPACE_READ,
        AidenRemoteCapability.WORKSPACE_MANAGE,
        AidenRemoteCapability.BOT_READ,
        AidenRemoteCapability.BOT_WRITE,
        AidenRemoteCapability.FILES_READ,
        AidenRemoteCapability.GIT_READ,
        AidenRemoteCapability.SCHEDULE_READ,
        AidenRemoteCapability.SCHEDULE_WRITE
    )

    private fun installation(
        instanceId: String,
        name: String,
        deviceId: String = "phone-$instanceId",
        endpoint: String = "https://$instanceId.local:7443",
        serverCapabilities: List<AidenRemoteCapability>? = defaultCapabilities,
        deviceCapabilities: List<AidenRemoteCapability> = serverCapabilities.orEmpty(),
        lastConnectedAt: Instant? = null
    ): AidenInstallation = AidenInstallation(
        instanceId = instanceId,
        deviceId = deviceId,
        name = name,
        endpoint = endpoint,
        serverSpkiSha256 = "sha256/test",
        deviceCapabilities = deviceCapabilities,
        serverCapabilities = serverCapabilities,
        createdAt = Instant.parse("2026-01-01T00:00:00Z"),
        lastConnectedAt = lastConnectedAt
    )

    private fun label(
        instanceId: String,
        name: String,
        kind: AidenMachineKind = AidenMachineKind.IMAC,
        finish: AidenMachineFinish = AidenMachineFinish.BLUE
    ): AidenMachineLabel = AidenMachineLabel(instanceId, name, kind, finish)

    private fun chatSummary(
        id: String,
        title: String,
        updatedAt: Instant,
        workspaceId: String = "ws",
        activity: AidenChatSummaryActivity = AidenChatSummaryActivity.IDLE,
        rowState: String? = null,
        unread: Boolean = false,
        failed: Boolean = false,
        doneAt: Instant? = null,
        pinnedAt: Instant? = null,
        attentionSince: Instant? = null,
        runStartedAt: Instant? = null,
        lastAssistantAt: Instant? = null
    ): AidenChatSummary = AidenChatSummary(
        id = id,
        workspaceId = workspaceId,
        title = title,
        titlePending = false,
        createdAt = updatedAt.minusSeconds(86_400),
        updatedAt = updatedAt,
        revision = "rev-$id",
        activity = activity,
        rowStateWire = rowState,
        unread = unread,
        lastRunFailed = failed,
        doneAt = doneAt,
        pinnedAt = pinnedAt,
        attentionSince = attentionSince,
        runStartedAt = runStartedAt,
        lastAssistantAt = lastAssistantAt
    )

    private fun botSummary(
        id: String,
        name: String,
        updatedAt: Instant,
        purpose: String = "",
        sessionState: AidenBotSessionState? = AidenBotSessionState.IDLE,
        needsYou: Boolean = false,
        lastActiveAt: Instant? = null,
        lastTurnEnd: AidenBotLastTurnEnd? = null
    ): AidenBotSummary = AidenBotSummary(
        id = id,
        name = name,
        purpose = purpose,
        avatar = AidenBotAvatarView(
            semantic = AidenBotSemanticAvatar.Recipe(
                AidenBotAvatarRecipe(shape = AidenBotAvatarShape.WISP, color = AidenBotAvatarColor.LILAC)
            )
        ),
        health = AidenBotHealth.READY,
        sessionState = sessionState,
        paused = sessionState == AidenBotSessionState.PAUSED,
        createdAt = updatedAt.minusSeconds(86_400),
        updatedAt = updatedAt,
        revision = "rev-$id",
        needsYou = needsYou,
        lastActiveAt = lastActiveAt,
        lastTurnEnd = lastTurnEnd
    )

    private fun workspace(
        id: String,
        name: String,
        permission: AidenWorkspacePermission = AidenWorkspacePermission.ASK,
        hasFolder: Boolean = true,
        isManagedWorktree: Boolean = false,
        noWorkspace: Boolean = false,
        branchName: String? = null,
        repositoryName: String? = null,
        git: AidenWorkspaceGitSummary? = null,
        revision: String = "rev-$id"
    ): AidenWorkspace = AidenWorkspace(
        id = id,
        name = name,
        permission = permission,
        hasFolder = hasFolder,
        isManagedWorktree = isManagedWorktree,
        noWorkspace = noWorkspace,
        branchName = branchName,
        repositoryName = repositoryName,
        git = git,
        revision = revision
    )

    @Test
    fun machinePreferencesAssignsLeastWornFinishAndPersists() = runBlocking {
        val dir = tempFolder.newFolder("machine-preferences")
        val store = AidenMachinePreferencesStore(dir)
        try {
            store.awaitLoaded()
            assertNull(store.saved("mac-a"))

            val first = store.preferences("mac-a")
            assertEquals(AidenMachineFinish.BLUE, first.finish)
            assertEquals(AidenMachineKind.IMAC, first.kind)
            assertFalse(first.isHidden)

            val second = store.preferences("mac-b")
            assertEquals(AidenMachineFinish.ORANGE, second.finish)
            val third = store.preferences("mac-c")
            assertEquals(AidenMachineFinish.GREEN, third.finish)

            store.update("mac-b") {
                it.copy(
                    nameOverride = "Studio Mac",
                    kind = AidenMachineKind.MACBOOK,
                    finish = AidenMachineFinish.PINK,
                    isHidden = true
                )
            }
            store.flush()

            val reloaded = AidenMachinePreferencesStore(dir)
            try {
                reloaded.awaitLoaded()
                assertEquals(store.saved("mac-a"), reloaded.saved("mac-a"))
                val savedB = reloaded.saved("mac-b")
                assertNotNull(savedB)
                assertEquals("Studio Mac", savedB?.nameOverride)
                assertEquals(AidenMachineKind.MACBOOK, savedB?.kind)
                assertEquals(AidenMachineFinish.PINK, savedB?.finish)
                assertTrue(savedB?.isHidden == true)

                // Blue, green and pink are worn once; orange is the least worn.
                assertEquals(AidenMachineFinish.ORANGE, reloaded.preferences("mac-d").finish)
                reloaded.remove("mac-b")
                assertNull(reloaded.saved("mac-b"))
                assertEquals("Studio Mac", store.saved("mac-b")?.nameOverride)
            } finally {
                reloaded.close()
            }
        } finally {
            store.close()
        }
    }

    @Test
    fun machineRowsResolveIdentityStatusesTransportAndRoster() = runBlocking {
        val macA = installation(
            instanceId = "abcd1234-aaaa",
            name = "Studio Mac",
            endpoint = "https://studio.ts.net:7443",
            lastConnectedAt = now.minusSeconds(3600)
        )
        val macB = installation(
            instanceId = "efgh5678-bbbb",
            name = "Studio Mac",
            endpoint = "https://studio.local:7443"
        )
        val store = AidenMachinePreferencesStore(tempFolder.newFolder("machine-rows"))
        try {
            store.awaitLoaded()
            store.preferences(macA.instanceId)
            store.preferences(macB.instanceId)

            val connections = listOf(
                AidenMachineConnectionInfo(macA, AidenMachineStatus.ONLINE, workspaceCount = 3),
                AidenMachineConnectionInfo(macB, AidenMachineStatus.OFFLINE, workspaceCount = 1)
            )
            val rows = aidenMachineRows(connections, store.snapshot.value.machines, activeInstanceId = macA.instanceId)

            assertEquals(2, rows.size)
            assertEquals("Studio Mac", rows[0].name)
            assertEquals("aaaa", rows[0].identitySuffix)
            assertEquals("bbbb", rows[1].identitySuffix)
            assertTrue(rows[0].isSelected)
            assertFalse(rows[1].isSelected)
            assertEquals(AidenEndpointType.TAILSCALE, rows[0].transport)
            assertEquals(AidenEndpointType.LOCAL_NETWORK, rows[1].transport)
            assertFalse(rows[0].offersReconnectNow)
            assertTrue(rows[1].offersReconnectNow)
            assertTrue(rows[1].canReconnect)
            assertEquals(AidenMachineStatus.OFFLINE, rows[1].status)
            assertEquals(AidenMachineStatus.ONLINE, rows[0].status)

            val roster = AidenMachineRoster.from(rows)
            assertTrue(roster.showsTabStrip)
            assertEquals(2, roster.tabMachines.size)
            assertEquals(2, roster.visible.size)
            assertEquals("Studio Mac (aaaa)", roster.labels.getValue(macA.instanceId).name)
            assertEquals(setOf(macB.instanceId), roster.offlineIds)
            assertEquals(1, roster.online)
            assertEquals(2, roster.total)

            store.update(macB.instanceId) { it.copy(isHidden = true) }
            val hiddenRows = aidenMachineRows(connections, store.snapshot.value.machines, macA.instanceId)
            val hiddenRoster = AidenMachineRoster.from(hiddenRows)
            assertTrue(hiddenRows[1].isHidden)
            assertEquals(1, hiddenRoster.visible.size)
            assertEquals(2, hiddenRoster.tabMachines.size)

            val facts = AidenMachineDetailFacts.facts(
                row = rows[0].copy(appVersion = "0.74.1"),
                openChats = 4,
                transportLabel = "Tailscale",
                lastSeenLabel = "Now"
            )
            assertEquals(
                listOf(
                    AidenMachineFactKind.CONNECTION,
                    AidenMachineFactKind.WORKSPACES,
                    AidenMachineFactKind.OPEN_CHATS,
                    AidenMachineFactKind.LAST_SEEN,
                    AidenMachineFactKind.VERSION
                ),
                facts.map { it.kind }
            )
            assertEquals(listOf("Tailscale", "3", "4", "Now", "0.74.1"), facts.map { it.value })
            assertEquals("2h", aidenLastConnectionAgo(now.minusSeconds(2 * 3600), now))
            assertNull(aidenLastConnectionAgo(null, now))
        } finally {
            store.close()
        }
    }

    @Test
    fun machineFilterMatchesAndSettlesWhenAMachineLeaves() {
        assertTrue(AidenUnifiedMachineFilter.All.matches("mac-a"))
        assertEquals(null, AidenUnifiedMachineFilter.All.machineId)
        assertTrue(AidenUnifiedMachineFilter.Machine("mac-a").matches("mac-a"))
        assertFalse(AidenUnifiedMachineFilter.Machine("mac-a").matches("mac-b"))
        assertEquals("mac-a", AidenUnifiedMachineFilter.Machine("mac-a").machineId)

        assertEquals(
            AidenUnifiedMachineFilter.All,
            AidenUnifiedMachineFilter.Machine("mac-gone").settled(listOf("mac-a", "mac-b"))
        )
        assertEquals(
            AidenUnifiedMachineFilter.Machine("mac-b"),
            AidenUnifiedMachineFilter.Machine("mac-b").settled(listOf("mac-a", "mac-b"))
        )
        assertEquals(
            AidenUnifiedMachineFilter.All,
            AidenUnifiedMachineFilter.All.settled(listOf("mac-a"))
        )
    }

    @Test
    fun chatsProjectionGroupsSortsFiltersAndCountsNeedsYouAcrossTwoMachines() {
        val labelA = label("mac-a", "Studio Mac", AidenMachineKind.IMAC, AidenMachineFinish.BLUE)
        val labelB = label("mac-b", "MacBook", AidenMachineKind.MACBOOK, AidenMachineFinish.ORANGE)
        val labelC = label("mac-c", "Hidden Mac", AidenMachineKind.MAC_MINI, AidenMachineFinish.GREEN)

        val hostA = AidenUnifiedChatHost(
            label = labelA,
            deviceId = "dev-a",
            status = AidenMachineStatus.ONLINE,
            chats = listOf(
                chatSummary("shared", "Shared on A", now.minusSeconds(60), workspaceId = "ws"),
                chatSummary("a-old", "Old title", now.minusSeconds(600), workspaceId = "ws"),
                chatSummary("a-old", "Old title newer", now.minusSeconds(400), workspaceId = "ws")
            ),
            workspaceNames = mapOf("ws" to "Alpha"),
            botNeedsYouCount = 2
        )
        val hostB = AidenUnifiedChatHost(
            label = labelB,
            deviceId = "dev-b",
            status = AidenMachineStatus.ONLINE,
            chats = listOf(
                chatSummary("shared", "Shared on B", now.minusSeconds(30), workspaceId = "ws"),
                chatSummary("b-new", "New B", now.minusSeconds(10), workspaceId = "wsb"),
                chatSummary(
                    "b-work",
                    "Working B",
                    now.minusSeconds(20),
                    activity = AidenChatSummaryActivity.ACTIVE,
                    rowState = "working",
                    runStartedAt = now.minusSeconds(300)
                ),
                chatSummary(
                    "b-needs",
                    "Needs B",
                    now.minusSeconds(40),
                    activity = AidenChatSummaryActivity.ACTIVE,
                    rowState = "needs_input",
                    attentionSince = now.minusSeconds(200)
                )
            ),
            workspaceNames = mapOf("ws" to "Beta", "wsb" to "Beta Web")
        )
        val hiddenHost = AidenUnifiedChatHost(
            label = labelC,
            deviceId = "dev-c",
            status = AidenMachineStatus.ONLINE,
            chats = listOf(
                chatSummary(
                    "c-needs",
                    "Hidden needs",
                    now.minusSeconds(5),
                    activity = AidenChatSummaryActivity.ACTIVE,
                    rowState = "needs_approval",
                    attentionSince = now.minusSeconds(50)
                )
            ),
            isHiddenFromInbox = true
        )
        val hosts = listOf(hostA, hostB, hiddenHost)

        val home = AidenChatsProjection.make(hosts, filter = AidenUnifiedMachineFilter.All, segment = AidenChatsSegment.HOME, now = now)
        assertEquals(
            listOf("b-new", "b-work", "shared", "b-needs", "shared", "a-old"),
            home.entries.map { it.summary.id }
        )
        assertEquals(setOf("b-new", "b-work", "shared", "b-needs", "a-old"), home.entries.map { it.summary.id }.toSet())
        assertTrue(home.entries.none { it.summary.id == "c-needs" })
        assertEquals("Old title newer", home.entries.first { it.summary.id == "a-old" }.summary.title)
        val sharedEntries = home.entries.filter { it.summary.id == "shared" }
        assertEquals(2, sharedEntries.size)
        assertEquals(setOf("mac-a", "mac-b"), sharedEntries.map { it.id.instanceId }.toSet())
        assertEquals(setOf("Alpha", "Beta"), sharedEntries.map { it.workspaceName }.toSet())
        assertTrue(sharedEntries.all { it.machineLabel != null })

        // Needs-you badge ignores the machine filter and hidden machines, but not offline ones.
        val filteredHome = AidenChatsProjection.make(
            hosts,
            filter = AidenUnifiedMachineFilter.Machine("mac-a"),
            segment = AidenChatsSegment.HOME,
            now = now
        )
        assertEquals(3, filteredHome.needsYouCount) // 1 needs-you chat on B + 2 from A's Bots
        assertTrue(filteredHome.entries.all { it.id.instanceId == "mac-a" })
        assertTrue(filteredHome.entries.all { it.machineLabel == null })
        assertEquals(3, filteredHome.machines.size)
        assertTrue(filteredHome.showsMachineStrip)

        val offlineB = hostB.copy(status = AidenMachineStatus.OFFLINE)
        val offlineProjection = AidenChatsProjection.make(
            listOf(hostA, offlineB),
            segment = AidenChatsSegment.HOME,
            now = now
        )
        assertEquals(2, offlineProjection.needsYouCount) // A's Bots only; B is offline
        assertTrue(offlineProjection.entries.any { it.id.instanceId == "mac-b" && !it.isOnline })
        assertTrue(offlineProjection.entries.any { it.machineLabel != null })

        val all = AidenChatsProjection.make(hosts, filter = AidenUnifiedMachineFilter.All, segment = AidenChatsSegment.ALL, now = now)
        assertTrue(all.entries.any { it.summary.id == "c-needs" && it.isHiddenFromInbox })
        assertEquals(7, all.entries.size)

        val inbox = AidenChatsProjection.make(hosts, filter = AidenUnifiedMachineFilter.All, segment = AidenChatsSegment.INBOX, now = now)
        assertEquals("b-needs", inbox.entries.first().summary.id)
        assertEquals("b-work", inbox.entries[1].summary.id)
        assertTrue(inbox.entries.any { it.summary.id == "b-new" })
        assertTrue(inbox.entries.none { it.summary.id == "c-needs" })

        val inboxFiltered = AidenChatsProjection.make(
            hosts,
            filter = AidenUnifiedMachineFilter.Machine("mac-a"),
            segment = AidenChatsSegment.INBOX,
            now = now
        )
        assertTrue(inboxFiltered.entries.all { it.id.instanceId == "mac-a" })
        assertTrue(inboxFiltered.entries.none { it.summary.id == "b-work" })
    }

    @Test
    fun chatBadgesCoverAttentionDoneAndUnreadStates() {
        val approval = chatSummary(
            "approval",
            "Approval",
            now,
            activity = AidenChatSummaryActivity.ACTIVE,
            rowState = "needs_approval"
        )
        val reply = chatSummary(
            "reply",
            "Reply",
            now,
            activity = AidenChatSummaryActivity.ACTIVE,
            rowState = "needs_input"
        )
        val working = chatSummary(
            "working",
            "Working",
            now,
            activity = AidenChatSummaryActivity.ACTIVE,
            rowState = "working"
        )
        val failed = chatSummary("failed", "Failed", now, unread = true, failed = true)
        val done = chatSummary(
            "done",
            "Done",
            now.minusSeconds(120),
            doneAt = now.minusSeconds(60),
            lastAssistantAt = now.minusSeconds(120)
        )
        val idle = chatSummary("idle", "Idle", now)
        val unread = chatSummary("unread", "Unread", now, unread = true)

        assertEquals(AidenChatBadgeKind.APPROVE, AidenChatBadges.badgeFor(approval)?.kind)
        assertEquals(AidenChatBadgeTone.WARNING, AidenChatBadges.badgeFor(approval)?.tone)
        assertEquals(AidenChatBadgeKind.REPLY, AidenChatBadges.badgeFor(reply)?.kind)
        assertEquals(AidenChatBadgeKind.WORKING, AidenChatBadges.badgeFor(working)?.kind)
        assertEquals(AidenChatBadgeTone.ACCENT, AidenChatBadges.badgeFor(working)?.tone)
        assertEquals(AidenChatBadgeKind.FAILED, AidenChatBadges.badgeFor(failed)?.kind)
        assertEquals(AidenChatBadgeTone.DANGER, AidenChatBadges.badgeFor(failed)?.tone)
        assertEquals(AidenChatBadgeKind.DONE, AidenChatBadges.badgeFor(done)?.kind)
        assertEquals(AidenChatBadgeTone.SUCCESS, AidenChatBadges.badgeFor(done)?.tone)
        assertNull(AidenChatBadges.badgeFor(idle))
        assertNull(AidenChatBadges.badgeFor(unread))
        assertTrue(AidenChatBadges.showsUnreadDot(unread))
        assertFalse(AidenChatBadges.showsUnreadDot(failed))
    }

    @Test
    fun botsAvailabilityResolvesGrantsAndExplainsEveryUnavailableCase() {
        val capable = installation("mac-a", "Studio Mac")
        val readOnly = installation(
            "mac-b",
            "Read Only",
            serverCapabilities = listOf(AidenRemoteCapability.BOT_READ),
            deviceCapabilities = listOf(AidenRemoteCapability.BOT_READ)
        )
        val unsupported = installation(
            "mac-c",
            "Old Mac",
            serverCapabilities = listOf(AidenRemoteCapability.CHAT_READ),
            deviceCapabilities = listOf(AidenRemoteCapability.CHAT_READ)
        )
        val notGranted = installation(
            "mac-d",
            "No Grant",
            serverCapabilities = listOf(AidenRemoteCapability.BOT_READ),
            deviceCapabilities = emptyList()
        )
        val noServerCaps = installation(
            "mac-e",
            "Unknown Mac",
            serverCapabilities = null,
            deviceCapabilities = emptyList()
        )

        val available = AidenBotsAvailability.resolve(capable)
        assertEquals(AidenBotsAvailability.Available(canWrite = true), available)
        assertTrue(available.canOpen)
        assertTrue(available.canWrite)
        assertNull(available.reason)
        assertNull(available.tabExplanationRes())

        val availableReadOnly = AidenBotsAvailability.resolve(readOnly)
        assertEquals(AidenBotsAvailability.Available(canWrite = false), availableReadOnly)
        assertTrue(availableReadOnly.canOpen)
        assertFalse(availableReadOnly.canWrite)

        assertEquals(AidenBotsAvailability.Unsupported, AidenBotsAvailability.resolve(unsupported))
        assertEquals(AidenBotsAvailability.Unsupported, AidenBotsAvailability.resolve(noServerCaps))
        assertEquals(AidenBotsAvailability.Unsupported, AidenBotsAvailability.resolve(null))
        assertEquals(AidenBotsAvailability.NotGranted, AidenBotsAvailability.resolve(notGranted))
        assertEquals(AidenBotsAvailability.MobileDisabled, AidenBotsAvailability.resolve(capable, mobileEnabled = false))

        assertEquals(AidenBotsAvailabilityReason.MOBILE_DISABLED, AidenBotsAvailability.MobileDisabled.reason)
        assertEquals(
            R.string.bots_availability_mobile_disabled,
            AidenBotsAvailability.MobileDisabled.tabExplanationRes()
        )
        assertEquals(
            R.string.bots_availability_unsupported,
            AidenBotsAvailability.Unsupported.tabExplanationRes()
        )
        assertEquals(
            R.string.bots_availability_not_granted,
            AidenBotsAvailability.NotGranted.tabExplanationRes()
        )
    }

    @Test
    fun botsProjectionGroupsSortsFiltersAndKeepsUnavailableExplanations() {
        val labelA = label("mac-a", "Studio Mac", AidenMachineKind.IMAC, AidenMachineFinish.BLUE)
        val labelB = label("mac-b", "Build Box", AidenMachineKind.MAC_MINI, AidenMachineFinish.ORANGE)
        val machineA = AidenUnifiedBotMachine(
            label = labelA,
            deviceId = "dev-a",
            status = AidenMachineStatus.ONLINE,
            availability = AidenBotsAvailability.Available(canWrite = true),
            bots = listOf(
                botSummary("writer", "Writer", now.minusSeconds(3600), purpose = "Drafts release notes"),
                botSummary("scout", "Scout", now.minusSeconds(300), purpose = "Watches the inbox"),
                botSummary("resting", "Resting", now.minusSeconds(1800), purpose = "Runs summaries", sessionState = AidenBotSessionState.PAUSED)
            ),
            conversations = listOf(
                AidenBotConversationItem(
                    chatId = "chat-writer",
                    botId = "writer",
                    title = "Release",
                    preview = "Drafted the notes",
                    activityState = AidenBotConversationActivityState.IDLE,
                    canRespondToApproval = false,
                    createdAt = now.minusSeconds(7200),
                    updatedAt = now.minusSeconds(240),
                    revision = "rev-chat-writer"
                )
            )
        )
        val machineB = AidenUnifiedBotMachine(
            label = labelB,
            deviceId = "dev-b",
            status = AidenMachineStatus.OFFLINE,
            availability = AidenBotsAvailability.NotGranted,
            bots = listOf(botSummary("hidden-bot", "Hidden Bot", now.minusSeconds(30)))
        )

        val projection = AidenUnifiedBotsProjection.make(listOf(machineA, machineB))
        assertEquals(2, projection.sections.size)
        val sectionA = projection.sections[0]
        assertEquals("mac-a", sectionA.instanceId)
        assertEquals(listOf("scout", "resting", "writer"), sectionA.rows.map { it.bot.id })
        assertEquals("dev-a", sectionA.rows[0].id.deviceId)
        assertEquals("Scout", sectionA.rows[0].bot.name)
        assertTrue(sectionA.rows[1].status(now) == sbtbiswas.AidenOnTheGo.features.bots.AidenBotTileStatus.PAUSED)
        val writerRow = sectionA.rows.first { it.bot.id == "writer" }
        assertEquals("Drafted the notes", writerRow.conversation?.preview)
        val sectionB = projection.sections[1]
        assertEquals("mac-b", sectionB.instanceId)
        assertTrue(sectionB.rows.isEmpty())
        assertEquals(AidenBotsAvailability.NotGranted, sectionB.availability)
        assertEquals(AidenMachineStatus.OFFLINE, sectionB.status)
        assertTrue(projection.showsMachineChrome)
        assertEquals(setOf("mac-b"), projection.offlineIds)
        assertTrue(projection.canOpenNewBot)
        assertNull(projection.allUnavailableReason)
        assertEquals(3, projection.totalBotCount)
        assertFalse(projection.isEmpty)

        val filtered = AidenUnifiedBotsProjection.make(
            listOf(machineA, machineB),
            filter = AidenUnifiedMachineFilter.Machine("mac-b")
        )
        assertEquals(1, filtered.sections.size)
        assertEquals("mac-b", filtered.sections.first().instanceId)
        assertTrue(filtered.sections.first().rows.isEmpty())
        assertEquals(AidenBotsAvailabilityReason.NOT_GRANTED, filtered.sections.first().availability.reason)

        val searching = AidenUnifiedBotsProjection.make(listOf(machineA, machineB), query = "inbox")
        assertEquals(1, searching.sections.size)
        assertEquals(listOf("scout"), searching.sections.first().rows.map { it.bot.id })

        val noMatch = AidenUnifiedBotsProjection.make(listOf(machineA, machineB), query = "nothing matches")
        assertTrue(noMatch.sections.isEmpty())
        assertTrue(noMatch.isEmpty)
        assertEquals(0, noMatch.totalBotCount)

        val single = AidenUnifiedBotsProjection.make(listOf(machineA))
        assertFalse(single.showsMachineChrome)

        val allUnavailable = AidenUnifiedBotsProjection.make(
            listOf(
                machineB.copy(availability = AidenBotsAvailability.Unsupported),
                machineB.copy(label = label("mac-c", "Other", AidenMachineKind.MACBOOK), deviceId = "dev-c", availability = AidenBotsAvailability.Unsupported)
            )
        )
        assertEquals(AidenBotsAvailabilityReason.UNSUPPORTED, allUnavailable.allUnavailableReason)
        assertFalse(allUnavailable.canOpenNewBot)
        assertTrue(allUnavailable.isEmpty)
        assertEquals(2, allUnavailable.sections.size)
    }

    @Test
    fun workspacesProjectionShowsGitBadgesChatCountsAndArchiveScope() {
        val labelA = label("mac-a", "Studio Mac", AidenMachineKind.IMAC, AidenMachineFinish.BLUE)
        val labelB = label("mac-b", "MacBook", AidenMachineKind.MACBOOK, AidenMachineFinish.ORANGE)
        val machineA = AidenUnifiedWorkspacesMachine(
            label = labelA,
            deviceId = "dev-a",
            status = AidenMachineStatus.ONLINE,
            workspaces = listOf(
                workspace(
                    id = "beta",
                    name = "Beta",
                    repositoryName = "aiden-agent",
                    git = AidenWorkspaceGitSummary(isRepo = true, branch = "main", uncommitted = 3)
                ),
                workspace(
                    id = "alpha",
                    name = "alpha",
                    branchName = "feature/x"
                ),
                workspace(id = "scratch", name = "Scratch", hasFolder = false),
                workspace(id = "hidden", name = "Chats", noWorkspace = true),
                workspace(id = "archived", name = "Archived", branchName = "old")
            ),
            chats = listOf(
                chatSummary("c1", "One", now, workspaceId = "beta"),
                chatSummary("c2", "Two", now, workspaceId = "beta"),
                chatSummary("c3", "Three", now, workspaceId = "alpha")
            ),
            archivedWorkspaceIds = setOf("archived"),
            extras = mapOf(
                "beta" to AidenUnifiedWorkspaceExtra(
                    folderPath = "~/Projects/aiden-agent",
                    ahead = 2,
                    behind = 1
                ),
                "alpha" to AidenUnifiedWorkspaceExtra(behind = 3)
            )
        )
        val machineB = AidenUnifiedWorkspacesMachine(
            label = labelB,
            deviceId = "dev-b",
            status = AidenMachineStatus.OFFLINE,
            workspaces = listOf(workspace(id = "gamma", name = "Gamma", hasFolder = true))
        )

        val active = AidenUnifiedWorkspacesProjection.make(listOf(machineA, machineB), scope = AidenWorkspacesScope.ACTIVE)
        assertEquals(2, active.sections.size)
        assertTrue(active.showsMachineChrome)
        assertFalse(active.isEmpty)
        assertEquals(setOf("mac-b"), active.offlineIds)
        val rowsA = active.sections[0].rows
        assertEquals(listOf("alpha", "Beta", "Scratch"), rowsA.map { it.workspace.name })
        assertTrue(active.sections[0].rows.all { it.id.deviceId == "dev-a" })
        assertEquals(listOf("Gamma"), active.sections[1].rows.map { it.workspace.name })

        val beta = rowsA.first { it.workspace.id == "beta" }
        assertEquals("main", beta.badges.branch)
        assertTrue(beta.badges.dirty)
        assertEquals(3, beta.badges.changes)
        assertEquals(2, beta.badges.ahead)
        assertEquals(1, beta.badges.behind)
        assertEquals("+2", beta.badges.aheadLabel)
        assertEquals("-1", beta.badges.behindLabel)
        assertEquals(2, beta.chatCount)
        assertEquals("~/Projects/aiden-agent", beta.folderPath)
        assertEquals("aiden-agent", beta.repositoryName)

        val alpha = rowsA.first { it.workspace.id == "alpha" }
        assertEquals("feature/x", alpha.badges.branch)
        assertFalse(alpha.badges.dirty)
        assertEquals(0, alpha.badges.changes)
        assertNull(alpha.badges.aheadLabel)
        assertEquals("-3", alpha.badges.behindLabel)
        assertEquals(1, alpha.chatCount)
        assertNull(alpha.folderPath)

        val scratch = rowsA.first { it.workspace.id == "scratch" }
        assertNull(scratch.badges.branch)
        assertFalse(scratch.badges.dirty)
        assertEquals(0, scratch.chatCount)

        val archived = AidenUnifiedWorkspacesProjection.make(
            listOf(machineA, machineB),
            scope = AidenWorkspacesScope.ARCHIVED
        )
        assertEquals(1, archived.sections.size)
        assertEquals(listOf("Archived"), archived.sections.first().rows.map { it.workspace.name })
        assertEquals(1, archived.archivedCount)

        val filtered = AidenUnifiedWorkspacesProjection.make(
            listOf(machineA, machineB),
            filter = AidenUnifiedMachineFilter.Machine("mac-a"),
            scope = AidenWorkspacesScope.ACTIVE
        )
        assertEquals(1, filtered.sections.size)
        assertEquals("mac-a", filtered.sections.first().instanceId)
        assertEquals(3, filtered.sections.first().rows.size)

        val queried = AidenUnifiedWorkspacesProjection.make(
            listOf(machineA, machineB),
            query = "aiden-agent"
        )
        assertEquals(listOf("Beta"), queried.sections.first().rows.map { it.workspace.name })
    }

    @Test
    fun machineEditDraftValidatesNamesAndLookChanges() {
        val look = AidenMachineLook(AidenMachineKind.IMAC, AidenMachineFinish.SILVER)
        val unchanged = AidenMachineEditDraft(
            originalName = "Studio Mac",
            ownName = "Studio Mac",
            originalLook = look
        )
        assertEquals("", unchanged.text)
        assertEquals("Studio Mac", unchanged.savedName)
        assertFalse(unchanged.canSave)
        assertFalse(unchanged.isTooLong)

        val renamed = unchanged.copy(text = "  My   Mac\t\n")
        assertEquals("My Mac", renamed.normalized)
        assertEquals("My Mac", renamed.savedName)
        assertTrue(renamed.canSave)

        val blank = unchanged.copy(text = "   ")
        assertEquals("", blank.normalized)
        assertEquals("Studio Mac", blank.savedName)
        assertFalse(blank.canSave)

        val tooLong = unchanged.copy(text = "a".repeat(AidenMachineEditDraft.MAX_LENGTH + 1))
        assertTrue(tooLong.isTooLong)
        assertFalse(tooLong.canSave)
        val atLimit = unchanged.copy(text = "a".repeat(AidenMachineEditDraft.MAX_LENGTH))
        assertFalse(atLimit.isTooLong)
        assertTrue(atLimit.canSave)

        val changedLook = AidenMachineEditDraft(
            originalName = "Studio Mac",
            ownName = "Studio Mac",
            originalLook = look,
            look = AidenMachineLook(AidenMachineKind.MACBOOK, AidenMachineFinish.ORANGE)
        )
        assertEquals("Studio Mac", changedLook.savedName)
        assertTrue(changedLook.canSave)

        val noOwnName = AidenMachineEditDraft(
            originalName = "Desk",
            ownName = null,
            originalLook = look
        )
        assertEquals("Desk", noOwnName.text)
        val cleared = noOwnName.copy(text = " ")
        assertNull(cleared.savedName)
        assertFalse(cleared.canSave)
        assertTrue(noOwnName.copy(text = "Desk 2").canSave)

        assertNull(AidenMachineDetailFacts.nameOverride("Studio Mac", "Studio Mac"))
        assertEquals("Desk Mac", AidenMachineDetailFacts.nameOverride("Desk Mac", "Studio Mac"))
        assertEquals(AidenEndpointType.TAILSCALE, aidenEndpointType("https://studio.ts.net:7443"))
        assertEquals(AidenEndpointType.LOCAL_NETWORK, aidenEndpointType("https://studio.local:7443"))
    }

    @Test
    fun botsSubtitleFormatsSingleMachineMultiMachineAndEmptyCounts() {
        assertNull(
            aidenBotsSubtitle(
                botCount = 0,
                machineNames = listOf("Studio Mac"),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "0 Bots",
                computersCountLabel = { "$it computers" }
            )
        )
        assertEquals(
            "1 Bot on Studio Mac",
            aidenBotsSubtitle(
                botCount = 1,
                machineNames = listOf("Studio Mac"),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "1 Bots",
                computersCountLabel = { "$it computers" }
            )
        )
        assertEquals(
            "3 Bots on Studio Mac",
            aidenBotsSubtitle(
                botCount = 3,
                machineNames = listOf("Studio Mac", " Studio Mac "),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "3 Bots",
                computersCountLabel = { "$it computers" }
            )
        )
        assertEquals(
            "5 Bots on 2 computers",
            aidenBotsSubtitle(
                botCount = 5,
                machineNames = listOf("Studio Mac", "MacBook Pro"),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "5 Bots",
                computersCountLabel = { "$it computers" }
            )
        )
        assertEquals(
            "2 Bots",
            aidenBotsSubtitle(
                botCount = 2,
                machineNames = listOf(" ", ""),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "2 Bots",
                computersCountLabel = { "$it computers" }
            )
        )
        assertEquals(
            "3 Bots sur Studio Mac",
            aidenBotsSubtitle(
                botCount = 3,
                machineNames = listOf("Studio Mac"),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "3 Bots",
                computersCountLabel = { "$it ordinateurs" },
                onFormat = "%1\$s sur %2\$s"
            )
        )
        assertEquals(
            "2 ordinateurs : 5 Bots",
            aidenBotsSubtitle(
                botCount = 5,
                machineNames = listOf("Studio Mac", "MacBook Pro"),
                oneBotLabel = "1 Bot",
                manyBotsLabel = "5 Bots",
                computersCountLabel = { "$it ordinateurs" },
                onFormat = "%2\$s : %1\$s"
            )
        )
    }

    @Test
    fun workspaceRowSubtitlePrefersBranchWithChangesThenBranchThenFolderFallback() {
        val labelA = label("mac-a", "Studio Mac", AidenMachineKind.IMAC, AidenMachineFinish.BLUE)
        val machine = AidenUnifiedWorkspacesMachine(
            label = labelA,
            deviceId = "dev-a",
            status = AidenMachineStatus.ONLINE,
            workspaces = listOf(
                workspace(
                    id = "dirty-branch",
                    name = "Mobile",
                    git = AidenWorkspaceGitSummary(isRepo = true, branch = "feature/mobile", uncommitted = 2)
                ),
                workspace(
                    id = "clean-branch",
                    name = "Main",
                    branchName = "main"
                ),
                workspace(
                    id = "dirty-no-branch",
                    name = "Detached",
                    git = AidenWorkspaceGitSummary(isRepo = true, branch = "", uncommitted = 3)
                ),
                workspace(
                    id = "plain-folder",
                    name = "Notes",
                    hasFolder = true
                )
            )
        )
        val rows = AidenUnifiedWorkspacesProjection.make(listOf(machine)).sections.single().rows
            .associateBy { it.workspace.id }

        assertEquals(
            "feature/mobile · 2 changes",
            aidenWorkspaceRowSubtitle(
                row = rows.getValue("dirty-branch"),
                changesLabel = "2 changes",
                fallbackFolderLabel = "Workspace folder"
            )
        )
        assertEquals(
            "main",
            aidenWorkspaceRowSubtitle(
                row = rows.getValue("clean-branch"),
                changesLabel = null,
                fallbackFolderLabel = "Workspace folder"
            )
        )
        assertEquals(
            "3 changes",
            aidenWorkspaceRowSubtitle(
                row = rows.getValue("dirty-no-branch"),
                changesLabel = "3 changes",
                fallbackFolderLabel = "Workspace folder"
            )
        )
        assertEquals(
            "Workspace folder",
            aidenWorkspaceRowSubtitle(
                row = rows.getValue("plain-folder"),
                changesLabel = null,
                fallbackFolderLabel = "Workspace folder"
            )
        )
    }
}
