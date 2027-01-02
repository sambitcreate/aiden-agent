package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.notifications.AidenDeepLink
import sbtbiswas.AidenOnTheGo.notifications.AidenNavigationDestination
import sbtbiswas.AidenOnTheGo.widgets.AidenQuickActionsWidgetProvider
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetDisplayModel
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetLinks
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetQuickAction
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetSnapshot
import sbtbiswas.AidenOnTheGo.widgets.AidenWidgetSnapshotStore
import java.io.File

class AidenWidgetsTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private fun fullSnapshot() = AidenWidgetSnapshot(
        pairedComputerCount = 2,
        onlineComputerCount = 2,
        needsYouCount = 1,
        activeRunCount = 2,
        headline = "Build the release",
        detail = "Running tests on Mac Studio",
        topChatInstanceId = "inst_1",
        topChatId = "chat-123",
        redactSensitiveText = false,
        updatedAtEpochMs = 1_760_000_000_000L
    )

    @Test
    fun snapshotStoreRoundTripsThroughDisk() {
        val store = AidenWidgetSnapshotStore(tempFolder.root)
        val snapshot = fullSnapshot()
        runBlocking { store.save(snapshot) }

        assertTrue(File(tempFolder.root, AidenWidgetSnapshotStore.FILE_NAME).isFile)
        assertEquals(snapshot, AidenWidgetSnapshotStore(tempFolder.root).load())
    }

    @Test
    fun snapshotStoreRecoversFromCorruptFile() {
        val file = File(tempFolder.root, AidenWidgetSnapshotStore.FILE_NAME)
        file.writeText("{ not valid json")
        val store = AidenWidgetSnapshotStore(tempFolder.root)

        assertNull(store.load())
        assertFalse(file.exists())
        runBlocking { store.save(fullSnapshot()) }
        assertEquals(fullSnapshot(), store.load())
    }

    @Test
    fun snapshotStoreRefusesFilesOverReadCap() {
        val file = File(tempFolder.root, AidenWidgetSnapshotStore.FILE_NAME)
        val oversized = """{"headline":"${"x".repeat(AidenWidgetSnapshotStore.MAX_BYTES)}"}"""
        file.writeText(oversized)
        assertTrue(file.length() > AidenWidgetSnapshotStore.MAX_BYTES)
        val store = AidenWidgetSnapshotStore(tempFolder.root)

        assertNull(store.load())
        assertFalse(file.exists())
        // Writes beyond the cap are ignored instead of creating an unreadable file.
        runBlocking {
            store.save(fullSnapshot().copy(headline = "x".repeat(AidenWidgetSnapshotStore.MAX_BYTES)))
        }
        assertNull(store.load())
        runBlocking { store.save(fullSnapshot()) }
        assertEquals(fullSnapshot(), store.load())
    }

    @Test
    fun snapshotStoreClearRemovesSnapshotAndAllowsFreshWrites() {
        val store = AidenWidgetSnapshotStore(tempFolder.root)
        runBlocking { store.save(fullSnapshot()) }
        assertNotNull(store.load())

        store.clear()
        assertNull(store.load())
        assertFalse(File(tempFolder.root, AidenWidgetSnapshotStore.FILE_NAME).exists())

        store.clear()
        runBlocking { store.save(fullSnapshot().copy(pairedComputerCount = 0)) }
        assertEquals(0, store.load()?.pairedComputerCount)
    }

    @Test
    fun unpairedSnapshotShowsAddComputerStateAndNeverLeaksTitle() {
        listOf(
            AidenWidgetDisplayModel.from(null),
            AidenWidgetDisplayModel.from(
                AidenWidgetSnapshot(headline = "Secret title", detail = "Hidden detail")
            ),
            AidenWidgetDisplayModel.from(
                AidenWidgetSnapshot(pairedComputerCount = 0, needsYouCount = 3, activeRunCount = 2)
            )
        ).forEach { model ->
            assertTrue(model.isUnpaired)
            assertEquals(0, model.pairedComputerCount)
            assertEquals(0, model.onlineComputerCount)
            assertEquals(0, model.needsYouCount)
            assertEquals(0, model.activeRunCount)
            assertNull(model.headline)
            assertNull(model.detail)
            assertNull(model.topChatUri)
            assertEquals(AidenWidgetLinks.INBOX, model.tapUri)
            assertFalse(model.showsNeedsYouBadge)
        }
    }

    @Test
    fun allClearOnlineShowsCountsWithoutALiveBadge() {
        val model = AidenWidgetDisplayModel.from(
            AidenWidgetSnapshot(pairedComputerCount = 2, onlineComputerCount = 2)
        )

        assertFalse(model.isUnpaired)
        assertEquals(2, model.pairedComputerCount)
        assertEquals(2, model.onlineComputerCount)
        assertEquals(0, model.needsYouCount)
        assertEquals(0, model.activeRunCount)
        assertNull(model.headline)
        assertNull(model.detail)
        assertNull(model.topChatUri)
        assertFalse(model.showsNeedsYouBadge)
        assertFalse(model.showsHeadline)
        assertFalse(model.showsDetail)
        assertEquals(AidenWidgetLinks.INBOX, model.tapUri)
    }

    @Test
    fun activeRunsKeepHeadlineAndOpenTopChat() {
        val model = AidenWidgetDisplayModel.from(fullSnapshot())

        assertFalse(model.isUnpaired)
        assertFalse(model.isRedacted)
        assertEquals(2, model.activeRunCount)
        assertEquals(1, model.needsYouCount)
        assertEquals("Build the release", model.headline)
        assertEquals("Running tests on Mac Studio", model.detail)
        assertEquals("aiden-otg://chat/chat-123?instance=inst_1", model.topChatUri)
        assertEquals("aiden-otg://chat/chat-123?instance=inst_1", model.tapUri)
        assertTrue(model.showsHeadline)
        assertTrue(model.showsDetail)
    }

    @Test
    fun needsYouCountDrivesBadgeAndFallsBackToInboxWithoutTopChat() {
        val model = AidenWidgetDisplayModel.from(
            AidenWidgetSnapshot(
                pairedComputerCount = 1,
                onlineComputerCount = 1,
                needsYouCount = 2
            )
        )

        assertFalse(model.isUnpaired)
        assertTrue(model.showsNeedsYouBadge)
        assertEquals(2, model.needsYouCount)
        assertNull(model.topChatUri)
        assertEquals(AidenWidgetLinks.INBOX, model.tapUri)
    }

    @Test
    fun redactedSnapshotStripsSensitiveContentAndFallsBackToInbox() {
        val sensitiveHeadline = "Secret launch codes — prompt: api key"
        val model = AidenWidgetDisplayModel.from(
            fullSnapshot().copy(
                needsYouCount = 2,
                headline = sensitiveHeadline,
                detail = "Bearer secret-token",
                redactSensitiveText = true
            )
        )

        assertTrue(model.isRedacted)
        assertNull(model.headline)
        assertNull(model.detail)
        assertNull(model.topChatUri)
        assertEquals(AidenWidgetLinks.INBOX, model.tapUri)
        assertEquals(2, model.needsYouCount)
        assertEquals(2, model.activeRunCount)
        assertEquals(2, model.onlineComputerCount)
        assertEquals(2, model.pairedComputerCount)
        assertFalse(model.showsHeadline)
        assertFalse(model.showsDetail)

        val visible = listOfNotNull(model.headline, model.detail, model.topChatUri, model.tapUri).joinToString(" ")
        assertFalse(visible.contains("Secret"))
        assertFalse(visible.contains("secret-token"))
    }

    @Test
    fun unsafeTopChatIdsFallBackToInbox() {
        listOf(
            fullSnapshot().copy(topChatId = "../secret"),
            fullSnapshot().copy(topChatInstanceId = "bad id"),
            fullSnapshot().copy(topChatId = null),
            fullSnapshot().copy(topChatInstanceId = null)
        ).forEach { snapshot ->
            val model = AidenWidgetDisplayModel.from(snapshot)
            assertNull(model.topChatUri)
            assertEquals(AidenWidgetLinks.INBOX, model.tapUri)
        }
    }

    @Test
    fun quickActionLinksUseDistinctDeepLinkTargets() {
        assertEquals("aiden-otg://new-chat", AidenWidgetLinks.quickActionUri(AidenWidgetQuickAction.NEW_CHAT))
        assertEquals("aiden-otg://live-voice", AidenWidgetLinks.quickActionUri(AidenWidgetQuickAction.LIVE_VOICE))
        assertEquals("aiden-otg://inbox", AidenWidgetLinks.quickActionUri(AidenWidgetQuickAction.INBOX))
        assertEquals("aiden-otg://workspaces", AidenWidgetLinks.quickActionUri(AidenWidgetQuickAction.WORKSPACES))
        assertEquals("aiden-otg://bots", AidenWidgetLinks.quickActionUri(AidenWidgetQuickAction.BOTS))
        assertEquals(5, AidenWidgetQuickAction.entries.map { it.uri }.distinct().size)

        // Every quick action target bound by the widget provider has a distinct view ID,
        // distinct request code, and parses into its matching in-app navigation destination.
        val bindings = AidenQuickActionsWidgetProvider.QUICK_ACTION_BINDINGS
        assertEquals(AidenWidgetQuickAction.entries.size, bindings.size)
        assertEquals(bindings.size, bindings.map { it.viewId }.distinct().size)
        assertEquals(bindings.size, bindings.map { it.requestCode }.distinct().size)
        assertEquals(AidenWidgetQuickAction.entries.toSet(), bindings.map { it.action }.toSet())

        assertEquals(AidenNavigationDestination.NewChat, AidenDeepLink.parse(AidenWidgetLinks.NEW_CHAT)?.destination)
        assertEquals(AidenNavigationDestination.LiveVoice(), AidenDeepLink.parse(AidenWidgetLinks.LIVE_VOICE)?.destination)
        assertEquals(AidenNavigationDestination.Inbox, AidenDeepLink.parse(AidenWidgetLinks.INBOX)?.destination)
        assertEquals(AidenNavigationDestination.Workspaces, AidenDeepLink.parse(AidenWidgetLinks.WORKSPACES)?.destination)
        assertEquals(AidenNavigationDestination.Bots, AidenDeepLink.parse(AidenWidgetLinks.BOTS)?.destination)
    }

    @Test
    fun topChatLinkUsesPathChatIdAndQueryInstance() {
        assertEquals("aiden-otg://chat/chat_1?instance=inst-1", AidenWidgetLinks.topChatUri("inst-1", "chat_1"))
        assertNull(AidenWidgetLinks.topChatUri(null, "chat_1"))
        assertNull(AidenWidgetLinks.topChatUri("inst-1", null))
        assertNull(AidenWidgetLinks.topChatUri("inst-1", "chat/1"))
        assertNull(AidenWidgetLinks.topChatUri("inst 1", "chat_1"))
    }
}
