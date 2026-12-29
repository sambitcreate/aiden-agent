package sbtbiswas.AidenOnTheGo.navigation

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.ListDetail
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.Single
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass.Compact
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass.Expanded
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass.Medium

class AidenNavigationSceneTest {
    private val root = AidenNavigationStack.Root
    private val chat = AidenScreen.ChatDetail("c1")

    @Test
    fun phonesAndMediumWindowsShowTheTopScreenAlone() {
        val stack = root.push(chat)
        for (width in listOf(Compact, Medium)) {
            assertEquals(Single(chat), aidenNavigationScene(stack, width))
            assertEquals(Single(AidenScreen.ProductShell), aidenNavigationScene(root, width))
        }
    }

    @Test
    fun expandedWindowsPutTheShellBesideItsChats() {
        assertEquals("no chat open yet", ListDetail(null), aidenNavigationScene(root, Expanded))
        assertEquals(ListDetail(chat), aidenNavigationScene(root.push(chat), Expanded))

        val forked = root.push(chat).push(AidenScreen.ChatDetail("c2"))
        assertEquals(
            "a chat opened from a chat stays in the detail pane",
            ListDetail(AidenScreen.ChatDetail("c2")),
            aidenNavigationScene(forked, Expanded)
        )
    }

    @Test
    fun otherDetailDestinationsShareTheExpandedWindowWhileSetupsCoverIt() {
        val bot = AidenScreen.BotProfile("b1")
        assertEquals(ListDetail(bot), aidenNavigationScene(root.push(chat).push(bot), Expanded))
        assertEquals(ListDetail(chat), aidenNavigationScene(root.push(bot).push(chat), Expanded))
        assertEquals(
            ListDetail(AidenScreen.Settings()),
            aidenNavigationScene(root.push(AidenScreen.Settings()), Expanded)
        )
        assertEquals(
            Single(AidenScreen.BotEditor("b1")),
            aidenNavigationScene(root.push(AidenScreen.BotEditor("b1")), Expanded)
        )
        assertEquals(
            Single(AidenScreen.PairDesktop),
            aidenNavigationScene(root.push(AidenScreen.PairDesktop), Expanded)
        )
    }

    @Test
    fun aVerticalFoldableHingeSplitsMediumAndCompactWindows() {
        val bot = AidenScreen.BotProfile("b1")
        val stack = root.push(bot)
        assertEquals(ListDetail(bot), aidenNavigationScene(stack, Compact, hasVerticalHinge = true))
        assertEquals(ListDetail(bot), aidenNavigationScene(stack, Medium, hasVerticalHinge = true))
        assertEquals(Single(bot), aidenNavigationScene(stack, Medium, hasVerticalHinge = false))
    }

    @Test
    fun poppingAChatKeepsTheListDetailLayoutSoBackStaysInsideThePane() {
        val forked = root.push(chat).push(AidenScreen.ChatDetail("c2"))
        val before = aidenNavigationScene(forked, Expanded)
        val after = aidenNavigationScene(forked.pop()!!, Expanded)
        assertEquals(before.key, after.key)
        assertEquals(ListDetail(chat), after)
        assertEquals(before.key, aidenNavigationScene(forked.pop()!!.pop()!!, Expanded).key)
    }

    @Test
    fun onlyTheChatOpenedFromTheShellHidesItsUpArrow() {
        val forked = root.push(chat).push(AidenScreen.ChatDetail("c2"))
        assertTrue(forked.opensFromShell(chat))
        assertFalse(forked.opensFromShell(AidenScreen.ChatDetail("c2")))
        assertFalse(root.opensFromShell(AidenScreen.ProductShell))
    }
}
