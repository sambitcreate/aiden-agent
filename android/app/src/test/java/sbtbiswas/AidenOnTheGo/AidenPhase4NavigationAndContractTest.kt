package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.ListDetail
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.Single
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationStack
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.navigation.aidenNavigationScene
import sbtbiswas.AidenOnTheGo.navigation.supportsSplitView
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayout
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWindowWidthClass

class AidenPhase4NavigationAndContractTest {
    private val root = AidenNavigationStack.Root

    private val phase4SettingsPages = listOf(
        AidenSettingsPage.NOTIFICATIONS,
        AidenSettingsPage.MAC_TRANSCRIPTION,
        AidenSettingsPage.MEMORY
    )

    @Test
    fun liveVoiceRouteRoundTripsEveryOptionalScope() {
        assertLiveVoiceRoundTrip("live-voice", AidenScreen.LiveVoice())
        assertLiveVoiceRoundTrip(
            "live-voice|i=studio.mac:0_a-B",
            AidenScreen.LiveVoice(instanceId = "studio.mac:0_a-B")
        )
        assertLiveVoiceRoundTrip(
            "live-voice|i=mac-1|c=chat_000000000000000001",
            AidenScreen.LiveVoice(instanceId = "mac-1", chatId = "chat_000000000000000001")
        )
        assertLiveVoiceRoundTrip(
            "live-voice|i=mac-1|b=bot:00000000-0000-4000-8000-000000000057",
            AidenScreen.LiveVoice(instanceId = "mac-1", botId = "bot:00000000-0000-4000-8000-000000000057")
        )
        assertLiveVoiceRoundTrip(
            "live-voice|i=mac-1|c=chat-1|b=bot-1",
            AidenScreen.LiveVoice(instanceId = "mac-1", chatId = "chat-1", botId = "bot-1")
        )
    }

    @Test
    fun liveVoiceRouteRestoresAboveItsOpener() {
        val stack = root
            .push(AidenScreen.Settings(AidenSettingsPage.MEMORY))
            .push(AidenScreen.LiveVoice(instanceId = "studio", chatId = "chat-1"))
        val restored = AidenNavigationStack.decode(stack.encode())

        assertEquals(stack, restored)
        assertEquals(AidenScreen.LiveVoice(instanceId = "studio", chatId = "chat-1"), restored.current)
        assertEquals(AidenScreen.Settings(AidenSettingsPage.MEMORY), restored.pop()!!.current)
    }

    @Test
    fun liveVoiceDecodeRejectsMalformedUnsafeAndOversizedIds() {
        val malformed = listOf(
            "live-voice|",
            "live-voice|i=",
            "live-voice|i=abc|",
            "live-voice|i=abc|i=abc",
            "live-voice|c=chat-1|i=mac-1",
            "live-voice|i=mac-1|b=bot-1|c=chat-1",
            "live-voice|i=mac-1|x=other",
            "live-voice|i=mac-1=extra",
            "live-voice|junk",
            "live-voice|i=bad|id",
            "live-voice|i=bad id",
            "live-voice|i=../etc",
            "live-voice|i=ab\u0000cd",
            "live-voice|i=abc\n",
            "live-voice|i=" + "a".repeat(161),
            "live-voice|i=mac-1|c=" + "b".repeat(161),
            "live-voice|i=" + "a".repeat(600)
        )
        for (token in malformed) {
            assertEquals("$token should be dropped", root, AidenNavigationStack.decode(listOf(token)))
        }
    }

    @Test
    fun liveVoiceEncodeRejectsUnsafeIds() {
        val unsafe = listOf("", "bad|id", "bad id", "../etc", "bad\u0007id", "a".repeat(161))
        for (value in unsafe) {
            assertThrows(IllegalArgumentException::class.java) {
                AidenScreen.LiveVoice(instanceId = value).stateKey
            }
            assertThrows(IllegalArgumentException::class.java) {
                AidenScreen.LiveVoice(chatId = value).stateKey
            }
            assertThrows(IllegalArgumentException::class.java) {
                AidenScreen.LiveVoice(botId = value).stateKey
            }
        }
    }

    @Test
    fun phase4SettingsPagesRoundTripWithStableTokens() {
        val expected = listOf(
            AidenSettingsPage.NOTIFICATIONS to "settings|notifications",
            AidenSettingsPage.MAC_TRANSCRIPTION to "settings|mac-transcription",
            AidenSettingsPage.MEMORY to "settings|memory"
        )
        for ((page, token) in expected) {
            val screen = AidenScreen.Settings(page)
            assertEquals(token, screen.stateKey)
            val restored = AidenNavigationStack.decode(listOf("shell", token))
            assertEquals(root.push(screen), restored)
            assertEquals(screen, restored.current)
            assertEquals(page, AidenSettingsPage.fromToken(page.token))
        }
        assertEquals(
            "every Settings page keeps a distinct stable token",
            AidenSettingsPage.entries.size,
            AidenSettingsPage.entries.map { it.token }.toSet().size
        )
    }

    @Test
    fun liveVoiceStaysFullWindowWhilePhase4SettingsPagesSplit() {
        val liveVoice = AidenScreen.LiveVoice(instanceId = "studio.mac", chatId = "chat-1")
        assertFalse("Live Voice covers the whole window", liveVoice.supportsSplitView())
        assertEquals(
            Single(liveVoice),
            aidenNavigationScene(root.push(liveVoice), AidenWindowWidthClass.Expanded)
        )
        assertEquals(
            Single(liveVoice),
            aidenNavigationScene(root.push(liveVoice), AidenWindowWidthClass.Medium, hasVerticalHinge = true)
        )
        assertEquals(
            Single(liveVoice),
            aidenNavigationScene(root.push(liveVoice), AidenAdaptiveLayout.forWidth(1000.dp))
        )
        assertEquals(
            "Live Voice over a split destination still covers the window",
            Single(liveVoice),
            aidenNavigationScene(
                root.push(AidenScreen.Settings(AidenSettingsPage.MEMORY)).push(liveVoice),
                AidenWindowWidthClass.Expanded
            )
        )

        for (page in phase4SettingsPages) {
            val screen = AidenScreen.Settings(page)
            assertTrue("$screen splits on expanded windows", screen.supportsSplitView())
            val stack = root.push(screen)
            assertEquals(ListDetail(screen), aidenNavigationScene(stack, AidenWindowWidthClass.Expanded))
            assertEquals(ListDetail(screen), aidenNavigationScene(stack, AidenAdaptiveLayout.forWidth(1000.dp)))
            assertEquals(
                ListDetail(screen),
                aidenNavigationScene(stack, AidenWindowWidthClass.Medium, hasVerticalHinge = true)
            )
            assertEquals(Single(screen), aidenNavigationScene(stack, AidenWindowWidthClass.Compact))
            assertEquals(Single(screen), aidenNavigationScene(stack, AidenWindowWidthClass.Medium))
        }
    }

    private fun assertLiveVoiceRoundTrip(token: String, screen: AidenScreen.LiveVoice) {
        assertEquals(token, screen.stateKey)
        val restored = AidenNavigationStack.decode(listOf(token))
        assertEquals(root.push(screen), restored)
        assertEquals(screen, restored.current)
    }
}
