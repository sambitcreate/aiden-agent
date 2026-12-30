package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.geometry.Rect
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shell.AidenDockScrubbing
import sbtbiswas.AidenOnTheGo.features.shell.aidenDockSupportsRecents
import sbtbiswas.AidenOnTheGo.features.shell.aidenDrawerSecondaryInk
import sbtbiswas.AidenOnTheGo.features.shell.aidenRunningSummary
import sbtbiswas.AidenOnTheGo.features.shell.aidenSidebarSecondaryInk
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Snapshot
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Store
import sbtbiswas.AidenOnTheGo.models.AidenAppRouteV3
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerGeometry
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachineItem
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachines
import sbtbiswas.AidenOnTheGo.models.AidenDrawerStateV3
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenRouteKindV3
import sbtbiswas.AidenOnTheGo.persistence.AidenProductArea
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import java.io.File
import java.time.Instant

class AidenV3NavigationAndDockTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun aidenAppTabV3BarMappingMatchesIos() {
        assertEquals(
            listOf(AidenAppTabV3.CHATS, AidenAppTabV3.BOTS, AidenAppTabV3.WORKSPACES),
            AidenAppTabV3.barTabs
        )
        assertEquals(AidenAppTabV3.entries, AidenAppTabV3.listTabs)
        assertFalse(AidenAppTabV3.barTabs.contains(AidenAppTabV3.INBOX))
        assertEquals(AidenAppTabV3.CHATS, AidenAppTabV3.CHATS.barTab)
        assertEquals(AidenAppTabV3.BOTS, AidenAppTabV3.BOTS.barTab)
        assertEquals(AidenAppTabV3.WORKSPACES, AidenAppTabV3.WORKSPACES.barTab)
        assertEquals(AidenAppTabV3.CHATS, AidenAppTabV3.INBOX.barTab)
        assertEquals("chats", AidenAppTabV3.CHATS.wireValue)
        assertEquals("bots", AidenAppTabV3.BOTS.wireValue)
        assertEquals("workspaces", AidenAppTabV3.WORKSPACES.wireValue)
        assertEquals("inbox", AidenAppTabV3.INBOX.wireValue)
        assertEquals(AidenAppTabV3.INBOX, AidenAppTabV3.fromWireValue("inbox"))
        assertNull(AidenAppTabV3.fromWireValue("search"))
        assertNull(AidenAppTabV3.fromWireValue(null))
    }

    @Test
    fun aidenAppRoutesMatchIosOwnershipAndReachability() {
        val chat = AidenAppRouteV3.chat("mac-1", "dev-1", "chat-1")
        val fork = AidenAppRouteV3.fork("mac-1", "dev-1", "chat-1", "chat-0")
        val bot = AidenAppRouteV3.bot("mac-1", "dev-1", "bot-1")
        val workspace = AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1")
        val machine = AidenAppRouteV3.machine("mac-1")

        assertEquals(chat.screenKey, fork.screenKey)
        assertEquals(chat.screenKey, AidenAppRouteV3.chat("mac-1", "dev-1", "chat-1").screenKey)
        assertFalse(chat.screenKey == AidenAppRouteV3.chat("mac-1", "dev-1", "chat-2").screenKey)

        assertEquals(AidenAppTabV3.CHATS, chat.ownTab)
        assertEquals(AidenAppTabV3.CHATS, fork.ownTab)
        assertEquals(AidenAppTabV3.BOTS, bot.ownTab)
        assertEquals(AidenAppTabV3.WORKSPACES, workspace.ownTab)
        assertEquals(AidenAppTabV3.INBOX, AidenAppRouteV3.catchUpFinished.ownTab)
        assertNull(AidenAppRouteV3.machines.ownTab)
        assertNull(machine.ownTab)
        assertNull(AidenAppRouteV3.settings.ownTab)
        assertNull(AidenAppRouteV3.appearance.ownTab)
        assertNull(AidenAppRouteV3.scheduled.ownTab)
        assertNull(AidenAppRouteV3.usage.ownTab)

        assertTrue(chat.isConversation)
        assertTrue(fork.isConversation)
        assertTrue(bot.isConversation)
        assertFalse(workspace.isConversation)
        assertFalse(machine.isConversation)
        assertEquals("chat-1", fork.chatObjectId)
        assertNull(bot.chatObjectId)

        val installations = listOf(installation("mac-1", "dev-1"))
        assertTrue(chat.isReachable(installations))
        assertTrue(fork.isReachable(installations))
        assertTrue(machine.isReachable(installations))
        assertFalse(AidenAppRouteV3.chat("mac-1", "old-dev", "chat-1").isReachable(installations))
        assertFalse(AidenAppRouteV3.chat("mac-2", "dev-2", "chat-1").isReachable(installations))
        assertFalse(AidenAppRouteV3.machine("mac-2").isReachable(installations))
        assertTrue(AidenAppRouteV3.machines.isReachable(installations))
        assertTrue(AidenAppRouteV3.settings.isReachable(emptyList()))

        assertTrue(chat.belongsTo("mac-1"))
        assertTrue(fork.belongsTo("mac-1"))
        assertTrue(machine.belongsTo("mac-1"))
        assertFalse(chat.belongsTo("mac-2"))
        assertFalse(AidenAppRouteV3.machines.belongsTo("mac-1"))
        assertFalse(AidenAppRouteV3.settings.belongsTo("mac-1"))

        assertTrue(chat.isValid())
        assertTrue(fork.isValid())
        assertFalse(AidenAppRouteV3(kind = AidenRouteKindV3.CHAT).isValid())
        assertFalse(AidenAppRouteV3(kind = AidenRouteKindV3.FORK, instanceId = "i", deviceId = "d", objectId = "c").isValid())
        assertFalse(AidenAppRouteV3(kind = AidenRouteKindV3.MACHINE).isValid())
        assertTrue(AidenAppRouteV3.settings.isValid())
    }

    @Test
    fun v3SnapshotPersistsPerTabPathsAndRecentDestinations() = runBlocking {
        val store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        val installation = installation("mac-1", "dev-1", "Studio Mac")
        val chat = AidenAppRouteV3.chat("mac-1", "dev-1", "chat-1")
        val bot = AidenAppRouteV3.bot("mac-1", "dev-1", "bot-1")
        val workspace = AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1")
        val recents = listOf(
            AidenDockRecentItem("chat-1", "Fix build", "alpha", false, "mac-1", "Studio Mac"),
            AidenDockRecentItem("bot-1", "Review Bot", null, true, "mac-1", "Studio Mac")
        )
        val snapshot = AidenAppNavigationV3Snapshot(
            tab = AidenAppTabV3.INBOX,
            chatsPath = listOf(chat),
            inboxPath = listOf(AidenAppRouteV3.machines, AidenAppRouteV3.machine("mac-1")),
            botsPath = listOf(bot),
            workspacesPath = listOf(workspace),
            recentDestinations = recents
        ).withSavedPath(installation, AidenAppTabV3.WORKSPACES, listOf(workspace))

        assertTrue(store.save(snapshot))
        val file = File(tempFolder.root, AidenAppNavigationV3Store.FILE_NAME)
        assertTrue(file.exists())
        assertTrue(file.length() > 0L)
        assertTrue(file.length() <= AidenAppNavigationV3Store.MAX_SNAPSHOT_BYTES)
        assertEquals(snapshot.sanitized(), store.snapshot.value)

        val reloaded = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        ).load(installations = listOf(installation), selectedInstanceId = "mac-1")
        assertEquals(snapshot.sanitized(), reloaded)
        assertEquals(AidenAppTabV3.INBOX, reloaded.tab)
        assertEquals(AidenAppTabV3.CHATS, reloaded.barTab)
        assertEquals(recents, reloaded.recentDestinations)
        assertEquals(listOf(workspace), reloaded.savedPath(installation = installation, tab = AidenAppTabV3.WORKSPACES))
    }

    @Test
    fun v3StoreRecordsRecentDestinationsDeduplicatedAndCapped() = runBlocking {
        val store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        assertTrue(store.save(AidenAppNavigationV3Snapshot()))
        for (index in 1..15) {
            store.recordRecentDestination(
                AidenDockRecentItem(
                    id = "id-$index",
                    title = "Title $index",
                    instanceId = "mac-1",
                    machineName = "Mac"
                )
            )
        }
        val after = store.recordRecentDestination(
            AidenDockRecentItem(
                id = "id-8",
                title = "Title 8 updated",
                instanceId = "mac-1",
                machineName = "Mac"
            )
        )
        assertEquals(AidenAppNavigationV3Snapshot.MAX_RECENT_DESTINATIONS, after.recentDestinations.size)
        assertEquals("id-8", after.recentDestinations.first().id)
        assertEquals("Title 8 updated", after.recentDestinations.first().title)
        assertEquals(1, after.recentDestinations.count { it.id == "id-8" })
        assertTrue(after.recentDestinations.none { it.id == "id-1" })

        val reloaded = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        ).load()
        assertEquals(after.recentDestinations, reloaded.recentDestinations)
    }

    @Test
    fun v3SnapshotRecoversFromCorruptOversizeAndUnknownFields() = runBlocking {
        val file = File(tempFolder.root, AidenAppNavigationV3Store.FILE_NAME)
        file.writeText("{ this is not json", Charsets.UTF_8)
        var store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        assertEquals(AidenAppNavigationV3Snapshot(), store.load())

        // A saved v3 stands for itself, readable or not: a corrupt v3 never falls back to v1.
        AidenProductNavigationStore(tempFolder.root).setSelectedWorkspaceId("mac-1", "ws-1")
        file.writeText("corrupt", Charsets.UTF_8)
        val withV1 = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        ).load(installations = listOf(installation("mac-1", "dev-1")))
        assertEquals(AidenAppNavigationV3Snapshot(), withV1)

        file.writeText(
            """
            {
              "tab": "search",
              "chatsPath": [
                {"kind":"chat","instanceId":"mac-1","deviceId":"dev-1","objectId":"chat-1"},
                {"kind":"from-a-later-build"},
                {"kind":"bot","instanceId":"mac-1","deviceId":"dev-1","objectId":""}
              ],
              "botsPath": "not-an-array",
              "savedPaths": {"k": [{"kind":"machines"}, {"kind":"unknown"}]},
              "recentDestinations": [
                {"id":"r1","title":"One","instanceId":"mac-1","machineName":"Mac"},
                {"id":"","title":"Bad","instanceId":"mac-1"},
                {"id":"r1","title":"Duplicate","instanceId":"mac-2"}
              ]
            }
            """.trimIndent(),
            Charsets.UTF_8
        )
        store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        val recovered = store.load()
        assertEquals(AidenAppTabV3.CHATS, recovered.tab)
        assertEquals(listOf(AidenAppRouteV3.chat("mac-1", "dev-1", "chat-1")), recovered.chatsPath)
        assertTrue(recovered.botsPath.isEmpty())
        assertEquals(listOf(AidenAppRouteV3.machines), recovered.savedPaths["k"])
        assertEquals(listOf("r1"), recovered.recentDestinations.map { it.id })
        assertEquals("One", recovered.recentDestinations.first().title)

        val huge = "{\"tab\":\"chats\",\"chatsPath\":[],\"padding\":\"" +
            "x".repeat(AidenAppNavigationV3Store.MAX_SNAPSHOT_BYTES + 1) + "\"}"
        file.writeText(huge, Charsets.UTF_8)
        assertTrue(file.length() > AidenAppNavigationV3Store.MAX_SNAPSHOT_BYTES)
        val oversize = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        ).load()
        assertEquals(AidenAppNavigationV3Snapshot(), oversize)
    }

    @Test
    fun v3SnapshotPrunesRoutesAndRecentsWhenMachineUnpairs() = runBlocking {
        val installationA = installation("mac-1", "dev-1", "Studio Mac")
        val installationB = installation("mac-2", "dev-2", "Laptop")
        val snapshot = AidenAppNavigationV3Snapshot(
            tab = AidenAppTabV3.CHATS,
            chatsPath = listOf(
                AidenAppRouteV3.machines,
                AidenAppRouteV3.machine("mac-1"),
                AidenAppRouteV3.settings
            ),
            inboxPath = listOf(AidenAppRouteV3.chat("mac-1", "dev-1", "chat-1")),
            botsPath = listOf(AidenAppRouteV3.bot("mac-2", "dev-2", "bot-2")),
            workspacesPath = listOf(
                AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1"),
                AidenAppRouteV3.workspace("mac-2", "dev-2", "ws-2")
            ),
            recentDestinations = listOf(
                AidenDockRecentItem("chat-1", "Fix", "alpha", false, "mac-1", "Studio Mac"),
                AidenDockRecentItem("bot-2", "Review", null, true, "mac-2", "Laptop")
            )
        )
            .withSavedPath(
                installationA,
                AidenAppTabV3.WORKSPACES,
                listOf(AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1"))
            )
            .withSavedPath(
                installationB,
                AidenAppTabV3.WORKSPACES,
                listOf(AidenAppRouteV3.workspace("mac-2", "dev-2", "ws-2"))
            )

        val edited = snapshot.removingInstance("mac-1")
        assertEquals(listOf(AidenAppRouteV3.machines), edited.chatsPath)
        assertTrue(edited.inboxPath.isEmpty())
        assertEquals(listOf(AidenAppRouteV3.bot("mac-2", "dev-2", "bot-2")), edited.botsPath)
        assertTrue(edited.workspacesPath.isEmpty())
        assertEquals(listOf("mac-2"), edited.recentDestinations.map { it.instanceId })
        assertTrue(edited.savedPath(installation = installationA, tab = AidenAppTabV3.WORKSPACES).isEmpty())
        assertEquals(
            listOf(AidenAppRouteV3.workspace("mac-2", "dev-2", "ws-2")),
            edited.savedPath(installation = installationB, tab = AidenAppTabV3.WORKSPACES)
        )

        val store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        assertTrue(store.save(snapshot))
        val purged = store.purge("mac-1")
        assertEquals(edited, purged)
        val reloaded = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        ).load()
        assertEquals(edited, reloaded)
    }

    @Test
    fun v3SnapshotDropsRoutesOutsideCurrentInstallationsOnLoad() = runBlocking {
        val installed = installation("mac-1", "dev-1")
        val retired = installation("mac-2", "dev-2")
        val snapshot = AidenAppNavigationV3Snapshot(
            tab = AidenAppTabV3.BOTS,
            chatsPath = listOf(
                AidenAppRouteV3.machines,
                AidenAppRouteV3.machine("mac-1"),
                AidenAppRouteV3.machine("mac-2")
            ),
            botsPath = listOf(AidenAppRouteV3.bot("mac-1", "old-device", "bot-1")),
            workspacesPath = listOf(AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1"))
        ).withSavedPath(
            retired,
            AidenAppTabV3.WORKSPACES,
            listOf(AidenAppRouteV3.workspace("mac-2", "dev-2", "ws-2"))
        )
        val expected = AidenAppNavigationV3Snapshot(
            tab = AidenAppTabV3.BOTS,
            chatsPath = listOf(AidenAppRouteV3.machines, AidenAppRouteV3.machine("mac-1")),
            workspacesPath = listOf(AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1"))
        )
        assertEquals(expected, snapshot.droppingRoutes(outside = listOf(installed)))

        val store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        assertTrue(store.save(snapshot))
        assertEquals(expected, store.load(installations = listOf(installed)))
    }

    @Test
    fun v3StoreMigratesV1SelectionsWithoutWritingUntilFirstSave() = runBlocking {
        val legacy = AidenProductNavigationStore(tempFolder.root)
        legacy.setSelectedWorkspaceId("mac-1", "ws-1")
        legacy.setSelectedBotId("mac-1", "bot-1")
        legacy.setSelectedArea("mac-1", AidenProductArea.WORKSPACES)
        legacy.setSelectedWorkspaceId("mac-2", "ws-2")
        legacy.setSelectedBotId("mac-2", "bot-2")

        val studio = installation("mac-1", "dev-1", "Studio")
        val laptop = installation("mac-2", "dev-2", "Laptop")
        val store = AidenAppNavigationV3Store(
            storageDir = tempFolder.root,
            ioDispatcher = Dispatchers.Unconfined
        )
        val migrated = store.load(
            installations = listOf(studio, laptop),
            selectedInstanceId = "mac-1"
        )
        assertEquals(AidenAppTabV3.WORKSPACES, migrated.tab)
        assertEquals(
            listOf(AidenAppRouteV3.workspace("mac-1", "dev-1", "ws-1")),
            migrated.workspacesPath
        )
        assertEquals(
            listOf(AidenAppRouteV3.bot("mac-1", "dev-1", "bot-1")),
            migrated.botsPath
        )
        assertEquals(
            listOf(AidenAppRouteV3.workspace("mac-2", "dev-2", "ws-2")),
            migrated.savedPath(installation = laptop, tab = AidenAppTabV3.WORKSPACES)
        )
        assertEquals(
            listOf(AidenAppRouteV3.bot("mac-2", "dev-2", "bot-2")),
            migrated.savedPath(installation = laptop, tab = AidenAppTabV3.BOTS)
        )

        val v3File = File(tempFolder.root, AidenAppNavigationV3Store.FILE_NAME)
        assertFalse(v3File.exists())
        assertTrue(store.save(migrated))
        assertTrue(v3File.exists())
        assertTrue(File(tempFolder.root, AidenAppNavigationV3Store.LEGACY_FILE_NAME).exists())

        val legacyAgain = AidenProductNavigationStore(tempFolder.root)
        assertEquals("ws-1", legacyAgain.selectedWorkspaceId("mac-1"))
        assertEquals("bot-1", legacyAgain.selectedBotId("mac-1"))
    }

    @Test
    fun dockRecentsDeduplicateCapAndFilterByTab() {
        val items = listOf(
            AidenDockRecentItem("chat-1", "First", "Workspace A", false, "mac-1", "Studio"),
            AidenDockRecentItem("chat-1", "Duplicate", "Workspace B", false, "mac-2", "Laptop"),
            AidenDockRecentItem("", "Blank", null, false, "mac-1", null),
            AidenDockRecentItem("bot-1", "Bot", null, true, "mac-1", "Studio"),
            AidenDockRecentItem("chat-2", "Second", null, false, "mac-2", "Laptop"),
            AidenDockRecentItem("chat-3", "Third", null, false, "mac-1", null),
            AidenDockRecentItem("chat-4", "Fourth", null, false, "mac-1", null)
        )

        val merged = AidenDockRecents.merge(items)
        assertEquals(listOf("chat-1", "bot-1", "chat-2", "chat-3"), merged.map { it.id })
        assertEquals("First", merged.first().title)
        assertEquals("Studio", merged.first().machineName)
        assertEquals(2, AidenDockRecents.merge(items, cap = 2).size)
        assertTrue(AidenDockRecents.merge(items, cap = 0).isEmpty())
        assertEquals(
            listOf("bot-1"),
            AidenDockRecents.forTab(AidenAppTabV3.BOTS, items).map { it.id }
        )
        assertEquals(
            listOf("chat-1", "chat-2", "chat-3", "chat-4"),
            AidenDockRecents.forTab(AidenAppTabV3.CHATS, items).map { it.id }
        )
        assertEquals(
            listOf("chat-1", "bot-1", "chat-2", "chat-3"),
            AidenDockRecents.forTab(AidenAppTabV3.WORKSPACES, items).map { it.id }
        )
        assertEquals(4, AidenDockRecents.CAP)
        assertEquals(12, AidenDockRecents.DRAWER_LIMIT)
    }

    @Test
    fun dockRecentsOpenOnLongPressForChatsBotsAndWorkspacesOnly() {
        assertTrue(aidenDockSupportsRecents(AidenAppTabV3.CHATS))
        assertTrue(aidenDockSupportsRecents(AidenAppTabV3.BOTS))
        assertTrue(aidenDockSupportsRecents(AidenAppTabV3.WORKSPACES))
        assertFalse(aidenDockSupportsRecents(AidenAppTabV3.INBOX))
    }

    @Test
    fun v3SnapshotSanitizesBoundsAndSavedPathKeys() {
        val installation = installation("mac-1", "dev-1")
        assertEquals(
            AidenAppRouteV3.storageKey("mac-1", "dev-1", "workspaces"),
            AidenAppNavigationV3Snapshot.savedPathKey(installation, AidenAppTabV3.WORKSPACES)
        )
        val route = AidenAppRouteV3.chat("mac-1", "dev-1", "chat-1")
        val longPath = List(20) { index ->
            AidenAppRouteV3.chat("mac-1", "dev-1", "chat-${index + 1}")
        }
        val recents = List(20) { index ->
            AidenDockRecentItem(
                id = "id-$index",
                title = "Title $index",
                instanceId = "mac-1",
                machineName = "Mac"
            )
        }
        val snapshot = AidenAppNavigationV3Snapshot(
            chatsPath = longPath,
            recentDestinations = recents
        ).withSavedPath(installation, AidenAppTabV3.WORKSPACES, longPath)
        val clean = snapshot.sanitized()
        assertEquals(AidenAppNavigationV3Snapshot.MAX_PATH_DEPTH, clean.chatsPath.size)
        assertEquals("chat-1", clean.chatsPath.first().objectId)
        assertEquals("chat-20", clean.chatsPath.last().objectId)
        assertEquals(AidenAppNavigationV3Snapshot.MAX_RECENT_DESTINATIONS, clean.recentDestinations.size)
        assertEquals(
            AidenAppNavigationV3Snapshot.MAX_PATH_DEPTH,
            clean.savedPath(installation = installation, tab = AidenAppTabV3.WORKSPACES).size
        )

        val invalid = AidenAppNavigationV3Snapshot(
            chatsPath = listOf(AidenAppRouteV3(kind = AidenRouteKindV3.CHAT), route)
        )
        assertEquals(listOf(route), invalid.sanitized().chatsPath)
    }

    @Test
    fun drawerMachineItemsReflectConnectionKeepAwakeAndRunsState() {
        val studio = installation("mac-a", "dev-a", "Studio Mac")
        val blank = installation("mac-b", "dev-b", "  ")
        val items = AidenDrawerMachines.build(
            installations = listOf(studio, blank),
            onlineInstanceIds = setOf("mac-a", "mac-b"),
            revokedInstanceIds = setOf("mac-b"),
            keepAwakeInstanceIds = setOf("mac-a"),
            activeRunsByInstance = mapOf("mac-a" to 2, "mac-b" to -1),
            needsYouByInstance = mapOf("mac-a" to 1),
            machineKinds = mapOf("mac-a" to AidenMachineKind.MAC_STUDIO),
            machineFinishes = mapOf("mac-a" to AidenMachineFinish.PURPLE)
        )
        assertEquals(2, items.size)

        val first = items[0]
        assertEquals("mac-a", first.instanceId)
        assertEquals("Studio Mac", first.name)
        assertTrue(first.isOnline)
        assertFalse(first.isRevoked)
        assertTrue(first.keepAwakeActive)
        assertEquals(2, first.activeRunsCount)
        assertEquals(1, first.needsYouCount)
        assertEquals(AidenMachineKind.MAC_STUDIO, first.machineKind)
        assertEquals(AidenMachineFinish.PURPLE, first.machineFinish)

        val second = items[1]
        assertEquals("mac-b", second.instanceId)
        assertEquals("mac-b", second.name)
        assertFalse(second.isOnline)
        assertTrue(second.isRevoked)
        assertFalse(second.keepAwakeActive)
        assertEquals(0, second.activeRunsCount)
        assertEquals(0, second.needsYouCount)
        assertEquals(AidenMachineKind.MACBOOK, second.machineKind)
        assertEquals(AidenMachineFinish.assignmentOrder[1], second.machineFinish)

        val defaults = AidenDrawerMachines.build(installations = emptyList())
        assertTrue(defaults.isEmpty())
        val single = AidenDrawerMachines.build(installations = listOf(studio)).single()
        assertEquals(AidenMachineKind.MAC_STUDIO, single.machineKind)
        assertEquals(AidenMachineFinish.BLUE, single.machineFinish)
        assertFalse(single.isOnline)
    }

    @Test
    fun drawerStateDerivesBadgeAndSelection() {
        val state = AidenDrawerStateV3(
            selectedTab = AidenAppTabV3.INBOX,
            needsYouCount = -4
        )
        assertEquals(AidenAppTabV3.CHATS, state.selectedBarTab)
        assertEquals(0, state.inboxBadgeCount)
        assertFalse(state.hasMachines)
        assertTrue(state.usageEnabled)

        val withMachine = state.copy(
            machines = listOf(AidenDrawerMachineItem("mac-1", "Studio", isOnline = true))
        )
        assertTrue(withMachine.hasMachines)
        assertEquals(AidenAppTabV3.INBOX, withMachine.selectedTab)
    }

    @Test
    fun drawerGeometryMatchesIosModel() {
        assertEquals(330f, AidenDrawerGeometry.width(402f), 0.001f)
        assertEquals(360f, AidenDrawerGeometry.width(2000f), 0.001f)
        assertEquals(144f, AidenDrawerGeometry.width(200f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.width(40f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.width(100f, leadingInset = 100f), 0.001f)
        assertEquals(330f, AidenDrawerGeometry.travel(402f), 0.001f)
        assertEquals(334f, AidenDrawerGeometry.travel(402f, leadingInset = 24f), 0.001f)

        assertEquals(0.5f, AidenDrawerGeometry.progress(0f, 165f, 330f), 0.001f)
        assertEquals(0.5f, AidenDrawerGeometry.progress(0f, -165f, 330f, rightToLeft = true), 0.001f)
        assertEquals(1f, AidenDrawerGeometry.progress(0.8f, 500f, 330f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.progress(0.2f, -500f, 330f), 0.001f)
        assertEquals(1f, AidenDrawerGeometry.progress(0.75f, 0f, 0f), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.progress(0.25f, 0f, 0f), 0.001f)

        assertTrue(AidenDrawerGeometry.settlesOpen(0.4f, 700f, 330f))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.4f, -700f, 330f))
        assertTrue(AidenDrawerGeometry.settlesOpen(0.4f, -700f, 330f, rightToLeft = true))
        assertTrue(AidenDrawerGeometry.settlesOpen(0.6f, 0f, 330f))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.4f, 0f, 330f))
        assertTrue(AidenDrawerGeometry.settlesOpen(0.6f, 0f, 0f))
        assertFalse(AidenDrawerGeometry.settlesOpen(0.4f, 0f, 0f))

        assertEquals(165f, AidenDrawerGeometry.contentOffset(0.5f, 330f, reduceMotion = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.contentOffset(0.5f, 330f, reduceMotion = true), 0.001f)
        assertEquals(-82.5f, AidenDrawerGeometry.drawerOffset(0f, 330f, reduceMotion = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.drawerOffset(1f, 330f, reduceMotion = false), 0.001f)
        assertEquals(0f, AidenDrawerGeometry.drawerOffset(0f, 330f, reduceMotion = true), 0.001f)
    }


    @Test
    fun dockScrubbingTracksSlotsRubberBandsAndRespectsReduceMotion() {
        // 3 equal slots across a 264px track: centers at 44, 132, 220 (LTR).
        assertEquals(44f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.CHATS, 264f, isRtl = false), 0.01f)
        assertEquals(132f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.BOTS, 264f, isRtl = false), 0.01f)
        assertEquals(220f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.WORKSPACES, 264f, isRtl = false), 0.01f)
        // INBOX maps to CHATS bar slot.
        assertEquals(44f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.INBOX, 264f, isRtl = false), 0.01f)
        // RTL mirrors outer slots cleanly.
        assertEquals(220f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.CHATS, 264f, isRtl = true), 0.01f)
        assertEquals(132f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.BOTS, 264f, isRtl = true), 0.01f)
        assertEquals(44f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.WORKSPACES, 264f, isRtl = true), 0.01f)
        assertEquals(0f, AidenDockScrubbing.slotCenterX(AidenAppTabV3.CHATS, 0f), 0.01f)

        val centers = mapOf(
            AidenAppTabV3.CHATS to 44f,
            AidenAppTabV3.BOTS to 132f,
            AidenAppTabV3.WORKSPACES to 220f
        )
        assertEquals(AidenAppTabV3.CHATS, AidenDockScrubbing.tabAtX(10f, centers))
        assertEquals(AidenAppTabV3.CHATS, AidenDockScrubbing.tabAtX(87f, centers))
        assertEquals(AidenAppTabV3.BOTS, AidenDockScrubbing.tabAtX(89f, centers))
        assertEquals(AidenAppTabV3.WORKSPACES, AidenDockScrubbing.tabAtX(260f, centers))
        assertNull(AidenDockScrubbing.tabAtX(100f, emptyMap()))

        // Rubber-band clamping keeps interior exact and damps overshoot by 25%.
        assertEquals(132f, AidenDockScrubbing.clampedCenterX(132f, 44f, 220f), 0.01f)
        assertEquals(34f, AidenDockScrubbing.clampedCenterX(4f, 44f, 220f), 0.01f)
        assertEquals(230f, AidenDockScrubbing.clampedCenterX(260f, 44f, 220f), 0.01f)

        // Loupe dimensions expand with lift & velocity, and stay fixed under Reduce Motion.
        assertEquals(66f, AidenDockScrubbing.lensWidthDp(66f, lift = 0f, velocityDpPerSec = 0f, reduceMotion = false), 0.01f)
        assertEquals(72f, AidenDockScrubbing.lensWidthDp(66f, lift = 1f, velocityDpPerSec = 0f, reduceMotion = false), 0.01f)
        assertEquals(90f, AidenDockScrubbing.lensWidthDp(66f, lift = 1f, velocityDpPerSec = 5000f, reduceMotion = false), 0.01f)
        assertEquals(66f, AidenDockScrubbing.lensWidthDp(66f, lift = 1f, velocityDpPerSec = 5000f, reduceMotion = true), 0.01f)

        assertEquals(41f, AidenDockScrubbing.lensHeightDp(41f, lift = 0f, reduceMotion = false), 0.01f)
        assertEquals(46f, AidenDockScrubbing.lensHeightDp(41f, lift = 1f, reduceMotion = false), 0.01f)
        assertEquals(41f, AidenDockScrubbing.lensHeightDp(41f, lift = 1f, reduceMotion = true), 0.01f)

        // Post-scrub tap suppression window prevents double-fire right after finger lift.
        assertFalse(AidenDockScrubbing.shouldSuppressTap(nowMillis = 1000L, lastScrubEndedMillis = 0L))
        assertTrue(AidenDockScrubbing.shouldSuppressTap(nowMillis = 1000L, lastScrubEndedMillis = 1000L))
        assertTrue(AidenDockScrubbing.shouldSuppressTap(nowMillis = 1259L, lastScrubEndedMillis = 1000L))
        assertFalse(AidenDockScrubbing.shouldSuppressTap(nowMillis = 1260L, lastScrubEndedMillis = 1000L))
        assertFalse(AidenDockScrubbing.shouldSuppressTap(nowMillis = 1400L, lastScrubEndedMillis = 1000L))
        assertFalse(AidenDockScrubbing.shouldSuppressTap(nowMillis = 900L, lastScrubEndedMillis = 1000L))

        // Physical draw-phase pill rect stays inside [0, trackWidth] in both LTR and RTL.
        val trackWidthPx = 264f
        val trackHeightPx = 48f
        val pillWidthPx = 66f
        val pillHeightPx = 41f
        for (isRtl in listOf(false, true)) {
            for (tab in AidenAppTabV3.barTabs) {
                val centerX = AidenDockScrubbing.slotCenterX(tab, trackWidthPx, isRtl = isRtl)
                val rect = AidenDockScrubbing.pillRectPx(
                    centerXPx = centerX,
                    trackHeightPx = trackHeightPx,
                    pillWidthPx = pillWidthPx,
                    pillHeightPx = pillHeightPx
                )
                assertEquals(centerX, (rect.left + rect.right) * 0.5f, 0.01f)
                assertEquals(pillWidthPx, rect.width, 0.01f)
                assertEquals(pillHeightPx, rect.height, 0.01f)
                assertEquals(3.5f, rect.top, 0.01f)
                assertEquals(44.5f, rect.bottom, 0.01f)
                assertTrue("rect.left=${rect.left} in bounds for $tab rtl=$isRtl", rect.left >= 0f)
                assertTrue("rect.right=${rect.right} in bounds for $tab rtl=$isRtl", rect.right <= trackWidthPx)
            }
        }
        // RTL CHATS sits in the right slot; RTL WORKSPACES sits in the left slot.
        val rtlChatsRect = AidenDockScrubbing.pillRectPx(
            centerXPx = AidenDockScrubbing.slotCenterX(AidenAppTabV3.CHATS, trackWidthPx, isRtl = true),
            trackHeightPx = trackHeightPx,
            pillWidthPx = pillWidthPx,
            pillHeightPx = pillHeightPx
        )
        assertEquals(187f, rtlChatsRect.left, 0.01f)
        assertEquals(253f, rtlChatsRect.right, 0.01f)
        assertEquals(Rect.Zero, AidenDockScrubbing.pillRectPx(44f, 0f, pillWidthPx, pillHeightPx))
        assertEquals(Rect.Zero, AidenDockScrubbing.pillRectPx(44f, trackHeightPx, 0f, pillHeightPx))
    }

    @Test
    fun runningAccessorySummaryOpensSingleRunDirectlyAndSheetForMultiple() {
        val run1 = AidenHomeActiveRunItem("studio", "Studio", "chat-1", "Refactor dock", "Working", false)
        val run2 = AidenHomeActiveRunItem("studio", "Studio", "chat-2", "Fix tests", "Working", false)

        assertFalse(aidenRunningSummary(emptyList()).opensDirectly)
        assertTrue(aidenRunningSummary(listOf(run1)).opensDirectly)
        assertFalse(aidenRunningSummary(listOf(run1, run2)).opensDirectly)
    }

    @Test
    fun dockAndDrawerInkKeepsWcagAaContrastOnEveryPreset() {
        for (preset in AidenThemePresetID.entries.filterNot { it.isDynamic }) {
            for (dark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, dark)
                // Borderless dock resting pill sits directly over canvas (9% foreground mix).
                val restingDockPill = AidenPalette.mixColor(palette.canvas, palette.foreground, 0.09f)
                assertTrue(
                    "$preset dark=$dark borderless dock active icon on pill",
                    AidenPalette.contrastRatio(palette.foreground, restingDockPill) >= 4.5f
                )
                assertTrue(
                    "$preset dark=$dark borderless dock inactive icon on canvas",
                    AidenPalette.contrastRatio(palette.secondary, palette.canvas) >= 4.5f
                )
                // Lifted loupe + running accessory capsule: 94% raised over canvas.
                val runningCapsule = AidenPalette.mixColor(palette.canvas, palette.raised, 0.94f)
                assertTrue(
                    "$preset dark=$dark running accessory title contrast",
                    AidenPalette.contrastRatio(palette.foreground, runningCapsule) >= 4.5f
                )
                // Drawer rows sit on sidebar with palette ink.
                assertTrue(
                    "$preset dark=$dark drawer label",
                    AidenPalette.contrastRatio(palette.foreground, palette.sidebar) >= 4.5f
                )
                assertEquals(
                    "$preset dark=$dark sidebar/drawer secondary ink alias parity",
                    aidenSidebarSecondaryInk(palette),
                    aidenDrawerSecondaryInk(palette)
                )
                assertTrue(
                    "$preset dark=$dark drawer secondary row",
                    AidenPalette.contrastRatio(aidenSidebarSecondaryInk(palette), palette.sidebar) >= 4.5f
                )
                // Drawer floating bottom bar: solid accent compose pill + paired Search/Settings capsule.
                assertTrue(
                    "$preset dark=$dark drawer compose pill contrast",
                    AidenPalette.contrastRatio(palette.accentFill.content, palette.accentFill.fill) >= 4.5f
                )
                val drawerCapsule = AidenPalette.mixColor(palette.sidebar, palette.raised, 0.94f)
                assertTrue(
                    "$preset dark=$dark drawer paired capsule icon contrast",
                    AidenPalette.contrastRatio(palette.foreground, drawerCapsule) >= 4.5f
                )
                // Icons are non-text graphics: WCAG AA asks 3:1.
                assertTrue(
                    "$preset dark=$dark drawer keep-awake icon",
                    AidenPalette.contrastRatio(palette.successText, palette.sidebar) >= 3f
                )
            }
        }
    }

    private fun installation(
        instanceId: String,
        deviceId: String,
        name: String = instanceId
    ): AidenInstallation = AidenInstallation(
        instanceId = instanceId,
        deviceId = deviceId,
        name = name,
        endpoint = "https://$instanceId.example.test/api/aiden/v1",
        serverSpkiSha256 = "sha256/" + "A".repeat(43) + "=",
        createdAt = Instant.parse("2026-01-01T00:00:00Z"),
        deviceCapabilities = emptyList(),
        serverCapabilities = emptyList()
    )
}
