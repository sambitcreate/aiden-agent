package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.unit.dp
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.models.AidenRecentSearchesStore
import sbtbiswas.AidenOnTheGo.models.AidenSearchBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenSearchCategory
import sbtbiswas.AidenOnTheGo.models.AidenSearchChatEntry
import sbtbiswas.AidenOnTheGo.models.AidenSearchEngine
import sbtbiswas.AidenOnTheGo.models.AidenSearchIndexInput
import sbtbiswas.AidenOnTheGo.models.AidenSearchMachineEntry
import sbtbiswas.AidenOnTheGo.models.AidenSearchRelevance
import sbtbiswas.AidenOnTheGo.models.AidenSearchResult
import sbtbiswas.AidenOnTheGo.models.AidenSearchScope
import sbtbiswas.AidenOnTheGo.models.AidenSearchWorkspaceEntry
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.ListDetail
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.Single
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationStack
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.navigation.aidenNavigationScene
import sbtbiswas.AidenOnTheGo.navigation.chatId
import sbtbiswas.AidenOnTheGo.navigation.opensFromShell
import sbtbiswas.AidenOnTheGo.navigation.supportsSplitView
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayout
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayoutClass
import sbtbiswas.AidenOnTheGo.ui.theme.AidenHingeBoundsDp
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass
import java.io.File
import java.time.Instant

class AidenSearchAndAdaptiveSplitTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val now: Instant = Instant.parse("2026-12-29T12:00:00Z")

    private fun stamp(secondsAgo: Long): Instant = now.minusSeconds(secondsAgo)

    private fun twoMachineIndex(): AidenSearchIndexInput = AidenSearchIndexInput(
        machines = listOf(
            AidenSearchMachineEntry(instanceId = "mac-1", name = "Studio Mac", isOnline = true),
            AidenSearchMachineEntry(instanceId = "mac-2", name = "Travel MacBook", isOnline = false)
        ),
        chats = listOf(
            AidenSearchChatEntry(
                id = "exact",
                title = "Deploy",
                instanceId = "mac-1",
                machineName = "Studio Mac",
                workspaceName = "Release",
                updatedAt = stamp(5_000)
            ),
            AidenSearchChatEntry(
                id = "prefix-new",
                title = "Deploy beta",
                instanceId = "mac-1",
                machineName = "Studio Mac",
                workspaceName = "Release",
                updatedAt = stamp(10)
            ),
            AidenSearchChatEntry(
                id = "prefix-mid",
                title = "Deploy checklist",
                instanceId = "mac-2",
                machineName = "Travel MacBook",
                workspaceName = "Release",
                updatedAt = stamp(20),
                isOnline = false
            ),
            AidenSearchChatEntry(
                id = "prefix-old",
                title = "Deploy alpha",
                instanceId = "mac-1",
                machineName = "Studio Mac",
                workspaceName = "Release",
                updatedAt = stamp(30)
            ),
            AidenSearchChatEntry(
                id = "word",
                title = "Weekly Deploy review",
                instanceId = "mac-1",
                machineName = "Studio Mac",
                workspaceName = "Release",
                updatedAt = stamp(5)
            ),
            AidenSearchChatEntry(
                id = "sub",
                title = "Redeploy notes",
                instanceId = "mac-2",
                machineName = "Travel MacBook",
                updatedAt = stamp(1),
                isOnline = false
            ),
            AidenSearchChatEntry(
                id = "meta",
                title = "Release notes",
                instanceId = "mac-1",
                machineName = "Studio Mac",
                workspaceName = "Deploy planning",
                updatedAt = stamp(0)
            ),
            AidenSearchChatEntry(
                id = "nomatch",
                title = "Lunch plans",
                instanceId = "mac-1",
                machineName = "Studio Mac",
                updatedAt = stamp(0)
            )
        )
    )

    @Test
    fun searchRanksExactPrefixWordSubstringAndMetadataThenRecency() {
        val results = AidenSearchEngine.search("deploy", AidenSearchScope.ALL, twoMachineIndex())
            .filterIsInstance<AidenSearchResult.ChatResult>()

        assertEquals(
            listOf("exact", "prefix-new", "prefix-mid", "prefix-old", "word", "sub", "meta"),
            results.map { it.chatId }
        )
        assertEquals(AidenSearchRelevance.EXACT, results[0].relevanceRank)
        assertEquals(AidenSearchRelevance.PREFIX, results[1].relevanceRank)
        assertEquals("same prefix rank sorts by recency", "prefix-new", results[1].chatId)
        assertEquals(AidenSearchRelevance.PREFIX, results[2].relevanceRank)
        assertEquals(AidenSearchRelevance.PREFIX, results[3].relevanceRank)
        assertEquals(AidenSearchRelevance.WORD_PREFIX, results[4].relevanceRank)
        assertEquals(AidenSearchRelevance.SUBSTRING, results[5].relevanceRank)
        assertEquals(AidenSearchRelevance.METADATA, results[6].relevanceRank)

        assertEquals(0..5, results[0].highlightRange)
        assertEquals(0..5, results[2].highlightRange)
        assertEquals(7..12, results[4].highlightRange)
        assertNull("a metadata-only match has no title range", results[6].highlightRange)
        assertEquals("Studio Mac", results[1].machineName)
        assertEquals("mac-2", results[2].instanceId)
        assertEquals("Travel MacBook", results[2].machineName)
        assertFalse(results[2].isOnline)
    }

    @Test
    fun searchMatchesMultipleTokensAcrossTitleAndMetadataCaseInsensitively() {
        val index = AidenSearchIndexInput(
            machines = listOf(
                AidenSearchMachineEntry(instanceId = "mac-1", name = "Studio Mac"),
                AidenSearchMachineEntry(instanceId = "mac-2", name = "Travel MacBook", isOnline = false)
            ),
            chats = listOf(
                AidenSearchChatEntry(
                    id = "c1",
                    title = "API Migration plan",
                    instanceId = "mac-1",
                    machineName = "Studio Mac",
                    workspaceName = "Backend",
                    updatedAt = now
                )
            ),
            bots = listOf(
                AidenSearchBotEntry(
                    id = "b1",
                    name = "Scout",
                    instanceId = "mac-2",
                    machineName = "Travel MacBook",
                    purpose = "Monitors release notes",
                    updatedAt = now
                )
            ),
            workspaces = listOf(
                AidenSearchWorkspaceEntry(
                    id = "w1",
                    name = "Aiden",
                    instanceId = "mac-1",
                    machineName = "Studio Mac",
                    branchName = "feat/search-split",
                    repositoryName = "aiden-agent",
                    updatedAt = now
                )
            )
        )

        val multi = AidenSearchEngine.search("aPi BaCkEnD", AidenSearchScope.CHATS, index)
        assertEquals(1, multi.size)
        val chat = multi.single() as AidenSearchResult.ChatResult
        assertEquals("c1", chat.chatId)
        assertEquals(AidenSearchRelevance.SUBSTRING, chat.relevanceRank)
        assertEquals(0..2, chat.highlightRange)
        assertEquals("Backend", chat.subtitle)

        assertTrue(AidenSearchEngine.search("API missing", AidenSearchScope.ALL, index).isEmpty())

        val bot = AidenSearchEngine.search("MONITORS", AidenSearchScope.BOTS, index).single()
            as AidenSearchResult.BotResult
        assertEquals("b1", bot.botId)
        assertEquals(AidenSearchRelevance.METADATA, bot.relevanceRank)
        assertEquals("Monitors release notes", bot.subtitle)
        assertNull(bot.highlightRange)

        val workspace = AidenSearchEngine.search("search-split", AidenSearchScope.WORKSPACES, index).single()
            as AidenSearchResult.WorkspaceResult
        assertEquals("w1", workspace.workspaceId)
        assertEquals(AidenSearchRelevance.METADATA, workspace.relevanceRank)
        assertEquals("feat/search-split · aiden-agent", workspace.subtitle)

        val machine = AidenSearchEngine.search("travel", AidenSearchScope.MACHINES, index).single()
            as AidenSearchResult.MachineResult
        assertEquals("mac-2", machine.instanceId)
        assertEquals(AidenSearchRelevance.PREFIX, machine.relevanceRank)
        assertEquals(0..5, machine.highlightRange)
        assertFalse(machine.isOnline)
    }

    @Test
    fun scopesFilterAcrossBothMachinesAndCarryAttribution() {
        val index = AidenSearchIndexInput(
            machines = listOf(
                AidenSearchMachineEntry(instanceId = "mac-1", name = "Studio Mac"),
                AidenSearchMachineEntry(instanceId = "mac-2", name = "Scout MacBook")
            ),
            chats = listOf(
                AidenSearchChatEntry(
                    id = "c1",
                    title = "Scout venue",
                    instanceId = "mac-1",
                    machineName = "Studio Mac",
                    updatedAt = now
                )
            ),
            bots = listOf(
                AidenSearchBotEntry(
                    id = "b1",
                    name = "Scout",
                    instanceId = "mac-2",
                    machineName = "Scout MacBook",
                    purpose = "Finds venue deals",
                    updatedAt = now
                )
            ),
            workspaces = listOf(
                AidenSearchWorkspaceEntry(
                    id = "w1",
                    name = "Scout tools",
                    instanceId = "mac-2",
                    machineName = "Scout MacBook",
                    branchName = "main",
                    updatedAt = now
                )
            )
        )
        assertTrue(index.hasMultipleMachines)
        assertFalse(
            AidenSearchIndexInput(
                machines = listOf(AidenSearchMachineEntry(instanceId = "mac-1", name = "Studio Mac")),
                chats = index.chats
            ).hasMultipleMachines
        )

        val all = AidenSearchEngine.search("scout", AidenSearchScope.ALL, index)
        assertEquals(
            setOf(
                AidenSearchCategory.CHAT,
                AidenSearchCategory.BOT,
                AidenSearchCategory.WORKSPACE,
                AidenSearchCategory.MACHINE
            ),
            all.map { it.category }.toSet()
        )
        assertEquals(AidenSearchResult.BotResult::class, all.first()::class)
        assertEquals(AidenSearchRelevance.EXACT, all.first().relevanceRank)

        val chat = all.filterIsInstance<AidenSearchResult.ChatResult>().single()
        assertEquals("mac-1", chat.instanceId)
        assertEquals("Studio Mac", chat.machineName)
        val bot = all.filterIsInstance<AidenSearchResult.BotResult>().single()
        assertEquals("mac-2", bot.instanceId)
        assertEquals("Scout MacBook", bot.machineName)
        val workspace = all.filterIsInstance<AidenSearchResult.WorkspaceResult>().single()
        assertEquals("mac-2", workspace.instanceId)
        assertEquals("Scout MacBook", workspace.machineName)
        val machine = all.filterIsInstance<AidenSearchResult.MachineResult>().single()
        assertEquals("mac-2", machine.instanceId)
        assertEquals("Scout MacBook", machine.machineName)

        val onlyChats = AidenSearchEngine.search("scout", AidenSearchScope.CHATS, index)
        assertEquals(listOf("c1"), onlyChats.filterIsInstance<AidenSearchResult.ChatResult>().map { it.chatId })
        assertTrue(onlyChats.all { it is AidenSearchResult.ChatResult })

        val onlyBots = AidenSearchEngine.search("scout", AidenSearchScope.BOTS, index)
        assertEquals(listOf("b1"), onlyBots.filterIsInstance<AidenSearchResult.BotResult>().map { it.botId })
        assertTrue(onlyBots.all { it is AidenSearchResult.BotResult })

        val onlyWorkspaces = AidenSearchEngine.search("scout", AidenSearchScope.WORKSPACES, index)
        assertEquals(
            listOf("w1"),
            onlyWorkspaces.filterIsInstance<AidenSearchResult.WorkspaceResult>().map { it.workspaceId }
        )
        assertTrue(onlyWorkspaces.all { it is AidenSearchResult.WorkspaceResult })

        val onlyMachines = AidenSearchEngine.search("scout", AidenSearchScope.MACHINES, index)
        assertEquals(
            listOf("mac-2"),
            onlyMachines.filterIsInstance<AidenSearchResult.MachineResult>().map { it.instanceId }
        )
        assertTrue(onlyMachines.all { it is AidenSearchResult.MachineResult })
    }

    @Test
    fun emptyAndWhitespaceQueriesReturnNothing() {
        val index = twoMachineIndex()
        assertTrue(AidenSearchEngine.search("", AidenSearchScope.ALL, index).isEmpty())
        assertTrue(AidenSearchEngine.search("   \t\n ", AidenSearchScope.ALL, index).isEmpty())
        assertTrue(AidenSearchEngine.search("deploy", AidenSearchScope.ALL, AidenSearchIndexInput()).isEmpty())
    }

    @Test
    fun recentSearchesDeduplicateCapAndPersistAcrossInstances() = runBlocking {
        val storageDir = tempFolder.root
        val store = AidenRecentSearchesStore(storageDir)
        store.awaitLoaded()
        assertTrue(store.recentSearches.value.isEmpty())

        store.add("  Deploy   API  ")
        assertEquals(listOf("Deploy API"), store.recentSearches.value)

        store.record("Bots")
        store.add("deploy api")
        assertEquals(listOf("deploy api", "Bots"), store.recentSearches.value)

        store.add("   ")
        assertEquals(listOf("deploy api", "Bots"), store.recentSearches.value)

        for (index in 1..10) {
            store.add("query $index")
        }
        assertEquals(AidenRecentSearchesStore.MAX_RECENT, store.recentSearches.value.size)
        assertEquals(
            listOf("query 10", "query 9", "query 8", "query 7", "query 6", "query 5", "query 4", "query 3"),
            store.recentSearches.value
        )
        assertTrue(File(storageDir, "recent_searches.json").exists())

        store.remove("QUERY 6")
        assertEquals(
            listOf("query 10", "query 9", "query 8", "query 7", "query 5", "query 4", "query 3"),
            store.recentSearches.value
        )

        val reloaded = AidenRecentSearchesStore(storageDir)
        reloaded.awaitLoaded()
        assertEquals(store.recentSearches.value, reloaded.recentSearches.value)
        assertEquals(store.recentSearches.value, reloaded.currentSearches())

        reloaded.clearOne("query 5")
        assertFalse(reloaded.recentSearches.value.contains("query 5"))
        reloaded.clearAll()
        assertTrue(reloaded.recentSearches.value.isEmpty())

        val cleared = AidenRecentSearchesStore(storageDir)
        cleared.awaitLoaded()
        assertTrue(cleared.recentSearches.value.isEmpty())
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun recentSearchesLoadOffCallerThreadAndMergeQueriesAddedBeforeLoadCompletes() = runTest {
        val storageDir = tempFolder.newFolder("recent-async")
        File(storageDir, "recent_searches.json").writeText(
            """{"queries":["Older","Oldest"]}""",
            Charsets.UTF_8
        )
        val store = AidenRecentSearchesStore(
            storageDir = storageDir,
            ioDispatcher = StandardTestDispatcher(testScheduler)
        )
        assertTrue("disk load is asynchronous, not synchronous in init", store.recentSearches.value.isEmpty())

        store.add("Newest")
        assertEquals(listOf("Newest"), store.recentSearches.value)

        advanceUntilIdle()
        store.awaitLoaded()
        assertEquals(listOf("Newest", "Older", "Oldest"), store.recentSearches.value)

        val reloaded = AidenRecentSearchesStore(storageDir)
        reloaded.awaitLoaded()
        assertEquals(listOf("Newest", "Older", "Oldest"), reloaded.recentSearches.value)
    }

    @Test
    fun recentSearchesIgnoreFilesOverTheByteCap() = runBlocking {
        val storageDir = tempFolder.newFolder("recent-oversize")
        val hugeQuery = "a".repeat(70_000)
        File(storageDir, "recent_searches.json").writeText(
            """{"queries":["$hugeQuery"]}""",
            Charsets.UTF_8
        )
        val store = AidenRecentSearchesStore(storageDir)
        store.awaitLoaded()
        assertTrue(
            "a file past ${AidenRecentSearchesStore.MAXIMUM_BYTES} bytes is ignored",
            store.recentSearches.value.isEmpty()
        )
        store.add("Fresh")
        assertEquals(listOf("Fresh"), store.recentSearches.value)
    }

    @Test
    fun adaptiveLayoutExposesClassesAndFoldablePosture() {
        val compact = AidenAdaptiveLayout.forWidth(411.dp)
        assertEquals(AidenAdaptiveLayoutClass.COMPACT, compact.layoutClass)
        assertFalse(compact.usesNavigationRail)
        assertFalse(compact.supportsSplitView)

        val medium = AidenAdaptiveLayout.forWidth(700.dp)
        assertEquals(AidenAdaptiveLayoutClass.MEDIUM, medium.layoutClass)
        assertTrue(medium.usesNavigationRail)
        assertFalse(medium.supportsSplitView)

        val expanded = AidenAdaptiveLayout.forWidth(840.dp)
        assertEquals(AidenAdaptiveLayoutClass.EXPANDED, expanded.layoutClass)
        assertTrue(expanded.usesNavigationRail)
        assertTrue(expanded.supportsSplitView)

        val hinge = AidenHingeBoundsDp(left = 350.dp, top = 0.dp, right = 370.dp, bottom = 800.dp)
        val foldable = AidenAdaptiveLayout.forWidth(
            width = 720.dp,
            isTabletop = true,
            hasVerticalHinge = true,
            hingeBoundsDp = listOf(hinge)
        )
        assertEquals(AidenAdaptiveLayoutClass.MEDIUM, foldable.layoutClass)
        assertTrue(foldable.isTabletop)
        assertTrue(foldable.hasVerticalHinge)
        assertTrue(foldable.supportsSplitView)
        assertEquals(listOf(hinge), foldable.hingeBoundsDp)

        assertEquals(AidenAdaptiveLayoutClass.COMPACT, AidenAdaptiveLayoutClass.forWidth(599.dp))
        assertEquals(AidenAdaptiveLayoutClass.MEDIUM, AidenAdaptiveLayoutClass.forWidth(600.dp))
        assertEquals(AidenAdaptiveLayoutClass.EXPANDED, AidenAdaptiveLayoutClass.forWidth(840.dp))
    }

    @Test
    fun everyDetailDestinationSplitsOnExpandedAndFoldableHinge() {
        val destinations = listOf(
            AidenScreen.ChatDetail("c1"),
            AidenScreen.BotChat("b1"),
            AidenScreen.BotProfile("b1"),
            AidenScreen.BotMemory("b1"),
            AidenScreen.BotWatches("b1"),
            AidenScreen.BotPeers("b1", "exchange-1"),
            AidenScreen.BotRoutineModels("b1"),
            AidenScreen.BotOpenWork("b1"),
            AidenScreen.BotAllowed("b1"),
            AidenScreen.WorkspaceFiles("w1"),
            AidenScreen.WorkspaceArtifacts("w1"),
            AidenScreen.WorkspaceGit("w1", opensCommit = true),
            AidenScreen.Settings(),
            AidenScreen.Settings(AidenSettingsPage.APPEARANCE),
            AidenScreen.Installations,
            AidenScreen.Usage
        )
        val expandedLayout = AidenAdaptiveLayout.forWidth(1000.dp)
        val foldableLayout = AidenAdaptiveLayout.forWidth(720.dp, hasVerticalHinge = true)

        assertTrue(destinations.all { it.supportsSplitView() })
        assertEquals(
            "the shell has a placeholder detail before a destination opens",
            ListDetail(null),
            aidenNavigationScene(AidenNavigationStack.Root, AidenWindowWidthClass.Expanded)
        )

        for (destination in destinations) {
            val stack = AidenNavigationStack.Root.push(destination)
            assertEquals(
                "$destination splits on an expanded window",
                ListDetail(destination),
                aidenNavigationScene(stack, AidenWindowWidthClass.Expanded)
            )
            assertEquals(
                "$destination splits through the adaptive layout class",
                ListDetail(destination),
                aidenNavigationScene(stack, AidenAdaptiveLayoutClass.EXPANDED)
            )
            assertEquals(
                "$destination splits through AidenAdaptiveLayout",
                ListDetail(destination),
                aidenNavigationScene(stack, expandedLayout)
            )
            assertEquals(
                "$destination splits on a vertical foldable hinge below 840dp",
                ListDetail(destination),
                aidenNavigationScene(stack, AidenWindowWidthClass.Medium, hasVerticalHinge = true)
            )
            assertEquals(
                "$destination splits through a hinge-aware AidenAdaptiveLayout",
                ListDetail(destination),
                aidenNavigationScene(stack, foldableLayout)
            )
            for (width in listOf(AidenWindowWidthClass.Compact, AidenWindowWidthClass.Medium)) {
                assertEquals(
                    "$destination stays single on $width without a vertical hinge",
                    Single(destination),
                    aidenNavigationScene(stack, width)
                )
            }
        }
    }

    @Test
    fun fullWindowFlowsStaySingleAndNestedDetailsKeepTheTopInThePane() {
        val root = AidenNavigationStack.Root
        val editor = AidenScreen.BotEditor("b1")
        val pair = AidenScreen.PairDesktop
        for (screen in listOf(editor, pair)) {
            assertFalse(screen.supportsSplitView())
            assertEquals(Single(screen), aidenNavigationScene(root.push(screen), AidenWindowWidthClass.Expanded))
            assertEquals(
                Single(screen),
                aidenNavigationScene(root.push(screen), AidenWindowWidthClass.Medium, hasVerticalHinge = true)
            )
        }

        val mixed = root.push(AidenScreen.ChatDetail("c1"))
            .push(AidenScreen.BotProfile("b1"))
            .push(AidenScreen.BotMemory("b1"))
        assertEquals(ListDetail(AidenScreen.BotMemory("b1")), aidenNavigationScene(mixed, AidenWindowWidthClass.Expanded))
        assertTrue(mixed.opensFromShell(AidenScreen.ChatDetail("c1")))
        assertFalse(mixed.opensFromShell(AidenScreen.BotProfile("b1")))

        val chat = AidenScreen.ChatDetail("c1")
        val bot = AidenScreen.BotProfile("b1")
        assertEquals("c1", chat.chatId)
        assertNull(bot.chatId)
        assertEquals("c1", ListDetail(chat).chatId)
        assertNull(ListDetail(bot).chatId)
    }
}
