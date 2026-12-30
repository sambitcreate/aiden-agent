package sbtbiswas.AidenOnTheGo

import androidx.activity.BackEventCompat
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.SnapSpec
import androidx.compose.animation.core.VectorConverter
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene
import sbtbiswas.AidenOnTheGo.navigation.AidenPredictiveBackDepth
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.AidenScreenTransitionStyle
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.navigation.ModalUnderlyingDimAlpha
import sbtbiswas.AidenOnTheGo.navigation.ModalUnderlyingScale
import sbtbiswas.AidenOnTheGo.navigation.PredictiveBackParallaxFraction
import sbtbiswas.AidenOnTheGo.navigation.PushParallaxFraction
import sbtbiswas.AidenOnTheGo.navigation.PushUnderlyingDimAlpha
import sbtbiswas.AidenOnTheGo.navigation.aidenNavigationLayerVisuals
import sbtbiswas.AidenOnTheGo.navigation.aidenSceneTransitionStyle
import sbtbiswas.AidenOnTheGo.navigation.aidenScreenTransitionStyle
import sbtbiswas.AidenOnTheGo.navigation.aidenTransitionDurationMillis
import sbtbiswas.AidenOnTheGo.navigation.predictiveBackDepth
import sbtbiswas.AidenOnTheGo.navigation.predictiveBackSeekFraction
import sbtbiswas.AidenOnTheGo.navigation.predictiveBackShift
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion

class AidenNavigationTransitionParityTest {
    private fun FiniteAnimationSpec<Float>.durationMillis(): Long =
        vectorize(Float.VectorConverter).getDurationNanos(
            AnimationVector1D(0f),
            AnimationVector1D(1f),
            AnimationVector1D(0f)
        ) / 1_000_000L

    @Test
    fun iosParityMotionTokensMatchExpectedDurationsAndCollapseUnderReduceMotion() {
        assertEquals(320, AidenMotion.SmoothDurationMillis)
        assertEquals(340, AidenMotion.ModalDurationMillis)
        assertEquals(160, AidenMotion.TabCrossfadeDurationMillis)

        assertEquals(320L, AidenMotion.smooth<Float>(reduceMotion = false).durationMillis())
        assertEquals(340L, AidenMotion.modal<Float>(reduceMotion = false).durationMillis())
        assertEquals(160L, AidenMotion.tabCrossfade<Float>(reduceMotion = false).durationMillis())

        assertTrue(AidenMotion.smooth<Float>(reduceMotion = true) is SnapSpec)
        assertTrue(AidenMotion.modal<Float>(reduceMotion = true) is SnapSpec)
        assertTrue(AidenMotion.tabCrossfade<Float>(reduceMotion = true) is SnapSpec)
        assertEquals(0L, AidenMotion.smooth<Float>(reduceMotion = true).durationMillis())
        assertEquals(0L, AidenMotion.modal<Float>(reduceMotion = true).durationMillis())
        assertEquals(0L, AidenMotion.tabCrossfade<Float>(reduceMotion = true).durationMillis())

        assertEquals(0f, AidenMotion.SmoothEasing.transform(0f), 0.001f)
        assertTrue(AidenMotion.SmoothEasing.transform(0.5f) > 0.85f)
        assertEquals(1f, AidenMotion.SmoothEasing.transform(1f), 0.001f)

        val enterSpring = AidenMotion.modalEnterSpring<Float>()
        assertEquals(0.86f, enterSpring.dampingRatio, 0.0001f)
        assertEquals(450f, enterSpring.stiffness, 0.0001f)
    }

    @Test
    fun modalAndSearchScreensResolveToTheirIosPresentationStyles() {
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenScreenTransitionStyle(AidenScreen.PairDesktop)
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenScreenTransitionStyle(AidenScreen.BotEditor(null))
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenScreenTransitionStyle(AidenScreen.BotEditor("bot-1"))
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenScreenTransitionStyle(AidenScreen.LiveVoice())
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenScreenTransitionStyle(AidenScreen.LiveVoice(instanceId = "mac-1", botId = "bot-1", autoStart = true))
        )
        assertEquals(
            AidenScreenTransitionStyle.SEARCH_OVERLAY,
            aidenScreenTransitionStyle(AidenScreen.Search)
        )
    }

    @Test
    fun standardNavigationDestinationsResolveToLayeredPush() {
        val pushScreens = listOf(
            AidenScreen.ProductShell,
            AidenScreen.ChatDetail("chat-1"),
            AidenScreen.BotChat("bot-1"),
            AidenScreen.BotProfile("bot-1"),
            AidenScreen.BotAllowed("bot-1"),
            AidenScreen.BotMemory("bot-1"),
            AidenScreen.BotWatches("bot-1"),
            AidenScreen.BotPeers("bot-1", "exchange-1"),
            AidenScreen.BotRoutineModels("bot-1"),
            AidenScreen.BotOpenWork("bot-1"),
            AidenScreen.WorkspaceFiles("ws-1"),
            AidenScreen.WorkspaceArtifacts("ws-1"),
            AidenScreen.WorkspaceGit("ws-1"),
            AidenScreen.Usage,
            AidenScreen.Installations,
            AidenScreen.Machines,
            AidenScreen.MachineDetail("mac-1"),
            AidenScreen.ScheduledTasks,
            AidenScreen.CatchUpFinished
        ) + AidenSettingsPage.entries.map { AidenScreen.Settings(it) }

        pushScreens.forEach { screen ->
            assertEquals(
                "Expected PUSH transition for $screen",
                AidenScreenTransitionStyle.PUSH,
                aidenScreenTransitionStyle(screen)
            )
        }
    }

    @Test
    fun sceneTransitionStyleFollowsIncomingOnForwardAndDepartingOnBack() {
        val shell = AidenNavigationScene.Single(AidenScreen.ProductShell)
        val split = AidenNavigationScene.ListDetail(AidenScreen.ChatDetail("chat-1"))
        val pair = AidenNavigationScene.Single(AidenScreen.PairDesktop)
        val search = AidenNavigationScene.Single(AidenScreen.Search)
        val chat = AidenNavigationScene.Single(AidenScreen.ChatDetail("chat-1"))

        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenSceneTransitionStyle(initial = shell, target = pair, isBack = false)
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenSceneTransitionStyle(initial = pair, target = shell, isBack = true)
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenSceneTransitionStyle(initial = split, target = pair, isBack = false)
        )
        assertEquals(
            AidenScreenTransitionStyle.MODAL_COVER,
            aidenSceneTransitionStyle(initial = pair, target = split, isBack = true)
        )

        assertEquals(
            AidenScreenTransitionStyle.SEARCH_OVERLAY,
            aidenSceneTransitionStyle(initial = shell, target = search, isBack = false)
        )
        assertEquals(
            AidenScreenTransitionStyle.SEARCH_OVERLAY,
            aidenSceneTransitionStyle(initial = search, target = shell, isBack = true)
        )

        // Navigating from Search into a result pushes horizontally; popping back to Search pops horizontally.
        assertEquals(
            AidenScreenTransitionStyle.PUSH,
            aidenSceneTransitionStyle(initial = search, target = chat, isBack = false)
        )
        assertEquals(
            AidenScreenTransitionStyle.PUSH,
            aidenSceneTransitionStyle(initial = chat, target = search, isBack = true)
        )
    }

    @Test
    fun transitionDurationsAndParallaxConstantsMatchIosParitySpec() {
        assertEquals(AidenMotion.SmoothDurationMillis, aidenTransitionDurationMillis(AidenScreenTransitionStyle.PUSH))
        assertEquals(AidenMotion.ModalDurationMillis, aidenTransitionDurationMillis(AidenScreenTransitionStyle.MODAL_COVER))
        assertEquals(AidenMotion.SmoothDurationMillis, aidenTransitionDurationMillis(AidenScreenTransitionStyle.SEARCH_OVERLAY))

        assertEquals(0.28f, PushParallaxFraction, 0.0001f)
        assertEquals(0.20f, PredictiveBackParallaxFraction, 0.0001f)
        assertEquals(0.97f, ModalUnderlyingScale, 0.0001f)
        assertEquals(0.12f, PushUnderlyingDimAlpha, 0.0001f)
    }

    @Test
    fun pushLayerVisualsDimUnderlyingScreenAndCastLeadingShadowOnTopLayer() {
        val earlyUnderlying = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = false,
            isTarget = false,
            fraction = 0.25f,
            reduceMotion = false
        )
        val lateUnderlying = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = false,
            isTarget = false,
            fraction = 0.75f,
            reduceMotion = false
        )
        assertTrue(earlyUnderlying.scrimAlpha > 0f && lateUnderlying.scrimAlpha > earlyUnderlying.scrimAlpha)
        assertTrue(lateUnderlying.scrimAlpha <= PushUnderlyingDimAlpha)
        assertEquals(0f, lateUnderlying.leadingEdgeShadowAlpha, 0.0001f)

        val incomingTop = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = false,
            isTarget = true,
            fraction = 0.5f,
            reduceMotion = false
        )
        assertEquals(0f, incomingTop.scrimAlpha, 0.0001f)
        assertTrue(incomingTop.leadingEdgeShadowAlpha > 0f)

        val popEarlyUnderlying = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = true,
            isTarget = true,
            fraction = 0.2f,
            reduceMotion = false
        )
        val popLateUnderlying = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = true,
            isTarget = true,
            fraction = 0.8f,
            reduceMotion = false
        )
        assertTrue(popEarlyUnderlying.scrimAlpha > popLateUnderlying.scrimAlpha)
        assertTrue(popLateUnderlying.scrimAlpha > 0f)

        val popDepartingTop = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = true,
            isTarget = false,
            fraction = 0.4f,
            reduceMotion = false
        )
        assertEquals(0f, popDepartingTop.scrimAlpha, 0.0001f)
        assertTrue(popDepartingTop.leadingEdgeShadowAlpha > 0f)
    }

    @Test
    fun modalCoverDimsUnderlyingScreenAndRestOrReduceMotionClearsVisuals() {
        val modalUnderlying = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.MODAL_COVER,
            isBack = false,
            isTarget = false,
            fraction = 0.5f,
            reduceMotion = false
        )
        assertEquals(ModalUnderlyingDimAlpha * 0.5f, modalUnderlying.scrimAlpha, 0.0001f)
        assertEquals(0f, modalUnderlying.leadingEdgeShadowAlpha, 0.0001f)

        val modalTop = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.MODAL_COVER,
            isBack = false,
            isTarget = true,
            fraction = 0.5f,
            reduceMotion = false
        )
        assertEquals(0f, modalTop.scrimAlpha, 0.0001f)
        assertEquals(0f, modalTop.leadingEdgeShadowAlpha, 0.0001f)

        for (style in AidenScreenTransitionStyle.entries) {
            for (boundary in listOf(0f, 1f)) {
                val resting = aidenNavigationLayerVisuals(
                    style = style,
                    isBack = false,
                    isTarget = false,
                    fraction = boundary,
                    reduceMotion = false
                )
                assertEquals(0f, resting.scrimAlpha, 0.0001f)
                assertEquals(0f, resting.leadingEdgeShadowAlpha, 0.0001f)
            }
            val reduced = aidenNavigationLayerVisuals(
                style = style,
                isBack = false,
                isTarget = false,
                fraction = 0.5f,
                reduceMotion = true
            )
            assertEquals(0f, reduced.scrimAlpha, 0.0001f)
            assertEquals(0f, reduced.leadingEdgeShadowAlpha, 0.0001f)
        }
    }

    @Test
    fun predictiveBackPublicApisRemainIntact() {
        assertEquals(0f, predictiveBackSeekFraction(0f), 0f)
        assertTrue(predictiveBackSeekFraction(0.5f) in 0.1f..0.3f)
        assertEquals(AidenPredictiveBackDepth(1f, 0.dp, 0.dp), predictiveBackDepth(0.5f, reduceMotion = true))
        assertEquals(0f, predictiveBackShift(0.5f, 1080f, 20f, BackEventCompat.EDGE_LEFT, reduceMotion = true), 0f)
    }
}
