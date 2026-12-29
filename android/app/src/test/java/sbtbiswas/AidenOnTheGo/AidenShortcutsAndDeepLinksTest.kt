package sbtbiswas.AidenOnTheGo

import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.intents.AidenIntentBotRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogSnapshot
import sbtbiswas.AidenOnTheGo.intents.AidenIntentChatRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentInstallationRecord
import sbtbiswas.AidenOnTheGo.intents.AidenIntentWorkspaceRecord
import sbtbiswas.AidenOnTheGo.intents.AidenLauncherShortcutPlanner
import sbtbiswas.AidenOnTheGo.intents.aidenAvailableDynamicShortcutSlots
import sbtbiswas.AidenOnTheGo.intents.toLauncherShortcutSpecs
import sbtbiswas.AidenOnTheGo.notifications.AidenDeepLink
import sbtbiswas.AidenOnTheGo.notifications.AidenNavigationDestination

class AidenShortcutsAndDeepLinksTest {
    @Test
    fun testStaticDestinationsRoundTripEveryBuilder() {
        val cases = listOf(
            Triple(AidenDeepLink.inboxUrl(), "aiden-otg://inbox", AidenNavigationDestination.Inbox),
            Triple(AidenDeepLink.botsUrl(), "aiden-otg://bots", AidenNavigationDestination.Bots),
            Triple(AidenDeepLink.workspacesUrl(), "aiden-otg://workspaces", AidenNavigationDestination.Workspaces),
            Triple(AidenDeepLink.catchUpUrl(), "aiden-otg://catch-up", AidenNavigationDestination.CatchUp),
            Triple(AidenDeepLink.searchUrl(), "aiden-otg://search", AidenNavigationDestination.Search),
            Triple(AidenDeepLink.machinesUrl(), "aiden-otg://machines", AidenNavigationDestination.Machines)
        )
        for ((url, literal, destination) in cases) {
            assertEquals(literal, url)
            val request = AidenDeepLink.parse(url)
            assertNotNull(url, request)
            assertEquals(destination, request?.destination)
            assertNull(request?.instanceId)
            assertNull(request?.workspaceId)
            assertFalse(request?.startsVoice == true)
        }
    }

    @Test
    fun testLiveVoiceDeepLinkRoundTripsEveryCombination() {
        val bare = AidenDeepLink.liveVoiceUrl()
        assertEquals("aiden-otg://live-voice", bare)
        val bareRequest = AidenDeepLink.parse(bare!!)
        assertNotNull(bareRequest)
        assertEquals(AidenNavigationDestination.LiveVoice(), bareRequest?.destination)
        assertNull(bareRequest?.instanceId)
        assertFalse(bareRequest?.startsVoice == true)

        val instanceOnly = AidenDeepLink.liveVoiceUrl(instanceId = "mac-1")
        assertEquals("aiden-otg://live-voice?instance=mac-1", instanceOnly)
        val instanceRequest = AidenDeepLink.parse(instanceOnly!!)
        assertEquals(AidenNavigationDestination.LiveVoice(), instanceRequest?.destination)
        assertEquals("mac-1", instanceRequest?.instanceId)

        val chat = AidenDeepLink.liveVoiceUrl(instanceId = "mac-1", chatId = "chat_1")
        assertEquals("aiden-otg://live-voice?instance=mac-1&chat=chat_1", chat)
        val chatRequest = AidenDeepLink.parse(chat!!)
        assertEquals(AidenNavigationDestination.LiveVoice(chatId = "chat_1"), chatRequest?.destination)
        assertEquals("mac-1", chatRequest?.instanceId)
        assertEquals("chat_1", (chatRequest?.destination as? AidenNavigationDestination.LiveVoice)?.chatId)
        assertNull((chatRequest?.destination as? AidenNavigationDestination.LiveVoice)?.botId)

        val bot = AidenDeepLink.liveVoiceUrl(instanceId = "mac-1", botId = "bot:ops.1")
        assertEquals("aiden-otg://live-voice?instance=mac-1&bot=bot:ops.1", bot)
        val botRequest = AidenDeepLink.parse(bot!!)
        assertEquals(AidenNavigationDestination.LiveVoice(botId = "bot:ops.1"), botRequest?.destination)
        assertEquals("mac-1", botRequest?.instanceId)

        val both = AidenDeepLink.liveVoiceUrl(instanceId = "mac-1", chatId = "chat_1", botId = "bot_1")
        assertEquals("aiden-otg://live-voice?instance=mac-1&chat=chat_1&bot=bot_1", both)
        val bothRequest = AidenDeepLink.parse(both!!)
        assertEquals(
            AidenNavigationDestination.LiveVoice(chatId = "chat_1", botId = "bot_1"),
            bothRequest?.destination
        )
        assertEquals("mac-1", bothRequest?.instanceId)

        val outOfOrder = AidenDeepLink.parse("aiden-otg://live-voice?bot=b1&instance=mac-1&chat=c1")
        assertEquals(
            AidenNavigationDestination.LiveVoice(chatId = "c1", botId = "b1"),
            outOfOrder?.destination
        )
        assertEquals("mac-1", outOfOrder?.instanceId)
    }

    @Test
    fun testScheduledTasksAndNewChatRoundTrip() {
        val scheduledBare = AidenDeepLink.scheduledTasksUrl()
        assertEquals("aiden-otg://scheduled-tasks", scheduledBare)
        val bareRequest = AidenDeepLink.parse(scheduledBare!!)
        assertEquals(AidenNavigationDestination.ScheduledTasks, bareRequest?.destination)
        assertNull(bareRequest?.instanceId)

        val scheduled = AidenDeepLink.scheduledTasksUrl("mac-1")
        assertEquals("aiden-otg://scheduled-tasks?instance=mac-1", scheduled)
        val scheduledRequest = AidenDeepLink.parse(scheduled!!)
        assertEquals(AidenNavigationDestination.ScheduledTasks, scheduledRequest?.destination)
        assertEquals("mac-1", scheduledRequest?.instanceId)

        val newChat = AidenDeepLink.newChatUrl(instanceId = "mac-1", workspaceId = "ws_1")
        assertEquals("aiden-otg://new-chat?instance=mac-1&workspace=ws_1", newChat)
        val newChatRequest = AidenDeepLink.parse(newChat)
        assertEquals(AidenNavigationDestination.NewChat, newChatRequest?.destination)
        assertEquals("mac-1", newChatRequest?.instanceId)
        assertEquals("ws_1", newChatRequest?.workspaceId)
    }

    @Test
    fun testChatPathLinksUsedByWidgetsStillOpenTheSameChat() {
        val widgetLink = "aiden-otg://chat/chat-123?instance=inst_1"
        val request = AidenDeepLink.parse(widgetLink)
        assertNotNull(request)
        assertEquals(AidenNavigationDestination.Chat("chat-123"), request?.destination)
        assertEquals("inst_1", request?.instanceId)
        assertNull(request?.workspaceId)
        assertFalse(request?.startsVoice == true)

        listOf(
            "aiden-otg://chat/chat-1",
            "aiden-otg://chat/chat-1/extra?instance=inst_1",
            "aiden-otg://chat//?instance=inst_1",
            "aiden-otg://chat/..%2Fsecret?instance=inst_1",
            "aiden-otg://chat/chat-1?instance=inst_1&chat=chat-2",
            "aiden-otg://chat/chat-1?instance=../bad",
            "aiden-otg://chat/chat-1?workspace=ws_1&instance=inst_1",
            "aiden-otg://chat/" + "c".repeat(161) + "?instance=inst_1"
        ).forEach { rejected -> assertNull(rejected, AidenDeepLink.parse(rejected)) }
    }

    @Test
    fun testNewRoutesRejectMalformedOversizedAndTraversalInput() {
        val longId = "x".repeat(161)
        val rejected = listOf(
            "aiden-otg://inbox?instance=mac",
            "aiden-otg://inbox/path",
            "aiden-otg://inbox#fragment",
            "aiden-otg://user@inbox",
            "aiden-otg://inbox:443",
            "aiden-otg://bots?bot=b1",
            "aiden-otg://bots?bad",
            "aiden-otg://workspaces?workspace=ws_1",
            "aiden-otg://catch-up?chat=c1",
            "aiden-otg://search?q=hello",
            "aiden-otg://machines?instance=mac",
            "aiden-otg://live-voice?workspace=ws_1",
            "aiden-otg://live-voice?unknown=value",
            "aiden-otg://live-voice?instance=../secret",
            "aiden-otg://live-voice?instance=%2e%2e%2fsecret",
            "aiden-otg://live-voice?instance=",
            "aiden-otg://live-voice?instance=$longId",
            "aiden-otg://live-voice?chat=bad%20id",
            "aiden-otg://live-voice?chat=c1&chat=c2",
            "aiden-otg://live-voice?bot=b1&bot=b2",
            "aiden-otg://live-voice?bot=bad%2Fid",
            "aiden-otg://live-voice/extra",
            "aiden-otg://live-voice#fragment",
            "aiden-otg://scheduled-tasks?chat=c1",
            "aiden-otg://scheduled-tasks?workspace=ws_1",
            "aiden-otg://scheduled-tasks?instance=../x",
            "aiden-otg://scheduled-tasks?instance=%2e%2e%2fx",
            "aiden-otg://scheduled-tasks?instance=a&instance=b",
            "aiden-otg://scheduled-tasks?instance=$longId",
            "aiden-otg://scheduled-tasks?instance",
            "aiden-otg://scheduled-tasks/path",
            "https://live-voice",
            "aiden-otg://unknown",
            "AIDEN-OTG://LIVE-VOICE?chat=../secret"
        )
        for (uri in rejected) {
            assertNull(uri, AidenDeepLink.parse(uri))
        }
        assertNull(AidenDeepLink.liveVoiceUrl(instanceId = "../secret"))
        assertNull(AidenDeepLink.liveVoiceUrl(chatId = "bad id"))
        assertNull(AidenDeepLink.liveVoiceUrl(botId = longId))
        assertNull(AidenDeepLink.liveVoiceUrl(instanceId = "mac-1", chatId = longId))
        assertNull(AidenDeepLink.scheduledTasksUrl("../secret"))
        assertNull(AidenDeepLink.scheduledTasksUrl("bad id"))
        assertNull(AidenDeepLink.scheduledTasksUrl(longId))
    }

    @Test
    fun testPlannerReturnsEmptyForEmptyOrUnpairedCatalog() {
        assertTrue(AidenLauncherShortcutPlanner.plan(AidenIntentCatalogSnapshot()).isEmpty())
        val unpaired = AidenIntentCatalogSnapshot(
            recentChats = listOf(AidenIntentChatRecord("chat_1", "orphan", "Title", updatedAtEpochMs = 10L)),
            bots = listOf(AidenIntentBotRecord("bot_1", "orphan", "Bot", lastActiveAtEpochMs = 20L))
        )
        assertTrue(AidenLauncherShortcutPlanner.plan(unpaired, maxCount = 4).isEmpty())
        val paired = pairedCatalog()
        assertTrue(AidenLauncherShortcutPlanner.plan(paired, maxCount = 0).isEmpty())
        assertTrue(AidenLauncherShortcutPlanner.plan(paired, maxCount = -1).isEmpty())
    }

    @Test
    fun testPlannerProducesHostScopedCollisionFreeIds() {
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(
                AidenIntentInstallationRecord("inst-a", "Studio Mac"),
                AidenIntentInstallationRecord("inst-b", "Laptop")
            ),
            recentChats = listOf(
                AidenIntentChatRecord("chat_1", "inst-a", "Alpha", updatedAtEpochMs = 100L),
                AidenIntentChatRecord("chat_1", "inst-b", "Beta", updatedAtEpochMs = 200L)
            ),
            bots = listOf(
                AidenIntentBotRecord("bot_1", "inst-a", "Scout", lastActiveAtEpochMs = 300L),
                AidenIntentBotRecord("bot_1", "inst-b", "Scout", lastActiveAtEpochMs = 400L)
            )
        )
        val specs = AidenLauncherShortcutPlanner.plan(catalog, maxCount = 4)
        assertEquals(4, specs.size)
        assertEquals(4, specs.map { it.id }.toSet().size)
        val requests = specs.mapNotNull { AidenDeepLink.parse(it.uri) }
        assertEquals(4, requests.size)

        val chatInstances = requests
            .mapNotNull { request ->
                (request.destination as? AidenNavigationDestination.Chat)?.let { chat ->
                    assertEquals("chat_1", chat.chatId)
                    request.instanceId
                }
            }
            .toSet()
        assertEquals(setOf("inst-a", "inst-b"), chatInstances)

        val botInstances = requests
            .mapNotNull { request ->
                (request.destination as? AidenNavigationDestination.BotChat)?.let { bot ->
                    assertEquals("bot_1", bot.botId)
                    request.instanceId
                }
            }
            .toSet()
        assertEquals(setOf("inst-a", "inst-b"), botInstances)

        val chatIds = specs.filterNot { it.isBot }.map { it.id }.toSet()
        val botIds = specs.filter { it.isBot }.map { it.id }.toSet()
        assertEquals(2, chatIds.size)
        assertEquals(2, botIds.size)
        assertTrue(chatIds.intersect(botIds).isEmpty())
        assertTrue(chatIds.all { it.contains("inst-a") || it.contains("inst-b") })
    }

    @Test
    fun testPlannerCapsAtMaxCountAndAssignsSequentialRanks() {
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
            recentChats = (1..6).map { index ->
                AidenIntentChatRecord(
                    id = "chat_$index",
                    instanceId = "inst-1",
                    title = "Chat $index",
                    updatedAtEpochMs = index * 100L
                )
            }
        )
        val specs = AidenLauncherShortcutPlanner.plan(catalog)
        assertEquals(4, specs.size)
        assertEquals(listOf(0, 1, 2, 3), specs.map { it.rank })
        assertEquals(listOf("Chat 6", "Chat 5", "Chat 4", "Chat 3"), specs.map { it.longLabel })
        val limited = AidenLauncherShortcutPlanner.plan(catalog, maxCount = 2)
        assertEquals(2, limited.size)
        assertEquals(listOf(0, 1), limited.map { it.rank })
        assertEquals(listOf("Chat 6", "Chat 5"), limited.map { it.longLabel })
    }

    @Test
    fun testPlannerTruncatesLabelsSafelyAndFallsBackWhenBlank() {
        val longTitle = "  A very\nlong   chat title\twith whitespace and " + "x".repeat(80) + "  "
        val emojiTitle = "a".repeat(24) + "\uD83D\uDE00" + "tail"
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
            recentChats = listOf(
                AidenIntentChatRecord("chat_long", "inst-1", longTitle, updatedAtEpochMs = 50L),
                AidenIntentChatRecord("chat_blank", "inst-1", "   \n\t ", updatedAtEpochMs = 40L),
                AidenIntentChatRecord("chat_emoji", "inst-1", emojiTitle, updatedAtEpochMs = 30L)
            ),
            bots = listOf(
                AidenIntentBotRecord("bot_1", "inst-1", "B".repeat(90), lastActiveAtEpochMs = 20L)
            )
        )
        val specs = AidenLauncherShortcutPlanner.plan(catalog, maxCount = 4)
        assertEquals(4, specs.size)
        for (spec in specs) {
            assertTrue(spec.shortLabel.isNotBlank())
            assertTrue(spec.longLabel.isNotBlank())
            assertTrue(spec.shortLabel.length <= AidenLauncherShortcutPlanner.MAX_SHORT_LABEL_LENGTH)
            assertTrue(spec.longLabel.length <= AidenLauncherShortcutPlanner.MAX_LONG_LABEL_LENGTH)
            assertFalse(spec.shortLabel.contains('\n'))
            assertFalse(spec.longLabel.contains('\t'))
            assertFalse(hasUnpairedSurrogate(spec.shortLabel))
            assertFalse(hasUnpairedSurrogate(spec.longLabel))
        }
        val longSpec = specs.first { it.id.contains("chat_long") }
        assertTrue(longSpec.shortLabel.endsWith("…"))
        assertTrue(longSpec.longLabel.endsWith("…"))
        val blankSpec = specs.first { it.id.contains("chat_blank") }
        assertEquals("Chat", blankSpec.shortLabel)
        assertEquals("Chat", blankSpec.longLabel)
        val emojiSpec = specs.first { it.id.contains("chat_emoji") }
        assertTrue(emojiSpec.shortLabel.length <= 25)
        assertFalse(hasUnpairedSurrogate(emojiSpec.shortLabel))
        val botSpec = specs.first { it.isBot }
        assertTrue(botSpec.shortLabel.endsWith("…"))
    }

    @Test
    fun testPlannerRedactsPersonalTitles() {
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
            recentChats = listOf(
                AidenIntentChatRecord("chat_1", "inst-1", "Q4 acquisition plan", updatedAtEpochMs = 20L)
            ),
            bots = listOf(
                AidenIntentBotRecord("bot_1", "inst-1", "Private Advisor", lastActiveAtEpochMs = 10L)
            )
        )
        val specs = AidenLauncherShortcutPlanner.plan(catalog, maxCount = 4, redactSensitive = true)
        assertEquals(2, specs.size)
        for (spec in specs) {
            val expected = if (spec.isBot) "Bot" else "Chat"
            assertEquals(expected, spec.shortLabel)
            assertEquals(expected, spec.longLabel)
            assertFalse(spec.shortLabel.contains("acquisition"))
            assertFalse(spec.longLabel.contains("Private"))
        }
        assertNotNull(AidenDeepLink.parse(specs[0].uri))
    }

    @Test
    fun testPlannerUsesLocalizedFallbackLabels() {
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
            recentChats = listOf(
                AidenIntentChatRecord("chat_1", "inst-1", "   ", updatedAtEpochMs = 20L)
            ),
            bots = listOf(
                AidenIntentBotRecord("bot_1", "inst-1", "", lastActiveAtEpochMs = 10L)
            )
        )
        val localized = AidenLauncherShortcutPlanner.plan(
            catalog,
            maxCount = 4,
            chatFallbackLabel = "Gespräch",
            botFallbackLabel = "Helfer"
        )
        val chat = localized.first { !it.isBot }
        val bot = localized.first { it.isBot }
        assertEquals("Gespräch", chat.shortLabel)
        assertEquals("Gespräch", chat.longLabel)
        assertEquals("Helfer", bot.shortLabel)
        assertEquals("Helfer", bot.longLabel)

        val redacted = AidenLauncherShortcutPlanner.plan(
            catalog,
            maxCount = 4,
            redactSensitive = true,
            chatFallbackLabel = "Chat FR",
            botFallbackLabel = "Bot FR"
        )
        assertEquals("Chat FR", redacted.first { !it.isBot }.shortLabel)
        assertEquals("Chat FR", redacted.first { !it.isBot }.longLabel)
        assertEquals("Bot FR", redacted.first { it.isBot }.shortLabel)
        assertEquals("Bot FR", redacted.first { it.isBot }.longLabel)

        val blankFallback = AidenLauncherShortcutPlanner.plan(
            catalog,
            chatFallbackLabel = "   ",
            botFallbackLabel = "\n"
        )
        assertEquals("Chat", blankFallback.first { !it.isBot }.shortLabel)
        assertEquals("Bot", blankFallback.first { it.isBot }.shortLabel)
    }

    @Test
    fun testDynamicShortcutSlotsReserveStaticManifestShortcuts() {
        assertEquals(3, aidenAvailableDynamicShortcutSlots(platformLimit = 5, staticCount = 2))
        assertEquals(0, aidenAvailableDynamicShortcutSlots(platformLimit = 4, staticCount = 4))
        assertEquals(1, aidenAvailableDynamicShortcutSlots(platformLimit = 5, staticCount = 4))
        assertEquals(0, aidenAvailableDynamicShortcutSlots(platformLimit = 4, staticCount = 5))
        assertEquals(0, aidenAvailableDynamicShortcutSlots(platformLimit = 0, staticCount = 2))
        assertEquals(4, aidenAvailableDynamicShortcutSlots(platformLimit = 10, staticCount = 2, requestedMax = 4))
        assertEquals(2, aidenAvailableDynamicShortcutSlots(platformLimit = 5, staticCount = 2, requestedMax = 2))
        assertEquals(0, aidenAvailableDynamicShortcutSlots(platformLimit = 5, staticCount = 2, requestedMax = -1))
    }

    @Test
    fun testPlannerExcludesArchivedWorkspacesAndInvalidRecords() {
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
            workspaces = listOf(
                AidenIntentWorkspaceRecord("ws_live", "inst-1", "Live"),
                AidenIntentWorkspaceRecord("ws_archived", "inst-1", "Archived", archived = true)
            ),
            archivedWorkspaceIdsByInstance = mapOf("inst-1" to listOf("ws_archived_map", "../bad")),
            recentChats = listOf(
                AidenIntentChatRecord("chat_live", "inst-1", "Live chat", workspaceId = "ws_live", updatedAtEpochMs = 50L),
                AidenIntentChatRecord("chat_archived", "inst-1", "Archived chat", workspaceId = "ws_archived", updatedAtEpochMs = 40L),
                AidenIntentChatRecord("chat_archived_map", "inst-1", "Archived map", workspaceId = "ws_archived_map", updatedAtEpochMs = 30L),
                AidenIntentChatRecord("chat_bad_ws", "inst-1", "Bad workspace", workspaceId = "../bad", updatedAtEpochMs = 20L),
                AidenIntentChatRecord("../bad", "inst-1", "Bad id", updatedAtEpochMs = 10L),
                AidenIntentChatRecord("chat_orphan", "inst-missing", "Orphan", updatedAtEpochMs = 5L)
            ),
            bots = listOf(
                AidenIntentBotRecord("bot_live", "inst-1", "Scout", isFavorite = true, lastActiveAtEpochMs = 30L),
                AidenIntentBotRecord("bad id", "inst-1", "Bad", lastActiveAtEpochMs = 25L),
                AidenIntentBotRecord("bot_orphan", "inst-missing", "Orphan", lastActiveAtEpochMs = 20L)
            )
        )
        val specs = AidenLauncherShortcutPlanner.plan(catalog, maxCount = 10)
        assertEquals(2, specs.size)
        val requests = specs.mapNotNull { AidenDeepLink.parse(it.uri) }
        assertEquals(2, requests.size)
        assertEquals(
            AidenNavigationDestination.Chat("chat_live"),
            requests.first { it.destination is AidenNavigationDestination.Chat }.destination
        )
        assertEquals(
            AidenNavigationDestination.BotChat("bot_live"),
            requests.first { it.destination is AidenNavigationDestination.BotChat }.destination
        )
        assertTrue(specs.none { it.id.contains("archived") || it.id.contains("orphan") || it.id.contains("bad") })
    }

    @Test
    fun testPlannerPrioritizesFavoriteBotsThenRecency() {
        val catalog = AidenIntentCatalogSnapshot(
            installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
            recentChats = listOf(
                AidenIntentChatRecord("chat_recent", "inst-1", "Recent Chat", updatedAtEpochMs = 1_000L)
            ),
            bots = listOf(
                AidenIntentBotRecord("bot_fav", "inst-1", "Favorite Bot", isFavorite = true, lastActiveAtEpochMs = 100L),
                AidenIntentBotRecord("bot_recent", "inst-1", "Recent Bot", lastActiveAtEpochMs = 900L)
            )
        )
        val specs = AidenLauncherShortcutPlanner.plan(catalog, maxCount = 3)
        assertEquals(3, specs.size)
        assertTrue(specs[0].isBot)
        assertEquals("Favorite Bot", specs[0].longLabel)
        assertFalse(specs[1].isBot)
        assertEquals("Recent Chat", specs[1].longLabel)
        assertTrue(specs[2].isBot)
        assertEquals("Recent Bot", specs[2].longLabel)
        assertEquals(listOf(0, 1, 2), specs.map { it.rank })
    }

    @Test
    fun testSnapshotHelperMatchesPlannerAndLegacyJsonDecodes() {
        val snapshot = pairedCatalog()
        assertEquals(
            AidenLauncherShortcutPlanner.plan(snapshot, maxCount = 2, redactSensitive = true),
            snapshot.toLauncherShortcutSpecs(maxCount = 2, redactSensitive = true)
        )
        val json = Json { ignoreUnknownKeys = true }
        val encoded = json.encodeToString(snapshot)
        assertEquals(snapshot, json.decodeFromString<AidenIntentCatalogSnapshot>(encoded))

        val legacy = """
            {
              "installations": [{"id": "inst-1", "name": "Mac"}],
              "workspaces": [{"id": "ws_1", "instanceId": "inst-1", "name": "Project"}],
              "activeInstallationId": "inst-1"
            }
        """.trimIndent()
        val decoded = json.decodeFromString<AidenIntentCatalogSnapshot>(legacy)
        assertEquals(1, decoded.installations.size)
        assertTrue(decoded.recentChats.isEmpty())
        assertTrue(decoded.bots.isEmpty())
        assertTrue(decoded.archivedWorkspaceIdsByInstance.isEmpty())
        assertEquals(false, decoded.workspaces.single().archived)
    }

    private fun pairedCatalog(): AidenIntentCatalogSnapshot = AidenIntentCatalogSnapshot(
        installations = listOf(AidenIntentInstallationRecord("inst-1", "Mac")),
        workspaces = listOf(AidenIntentWorkspaceRecord("ws_1", "inst-1", "Project")),
        activeInstallationId = "inst-1",
        recentChats = listOf(
            AidenIntentChatRecord("chat_1", "inst-1", "Design review", workspaceId = "ws_1", updatedAtEpochMs = 10L)
        ),
        bots = listOf(
            AidenIntentBotRecord("bot_1", "inst-1", "Scout", lastActiveAtEpochMs = 20L)
        )
    )

    private fun hasUnpairedSurrogate(value: String): Boolean {
        var index = 0
        while (index < value.length) {
            val char = value[index]
            if (Character.isHighSurrogate(char)) {
                if (index + 1 >= value.length || !Character.isLowSurrogate(value[index + 1])) return true
                index += 2
            } else if (Character.isLowSurrogate(char)) {
                return true
            } else {
                index += 1
            }
        }
        return false
    }
}
