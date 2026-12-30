package sbtbiswas.AidenOnTheGo

import androidx.activity.BackEventCompat
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.SeekableTransitionState
import androidx.compose.animation.core.SnapSpec
import androidx.compose.animation.core.VectorConverter
import androidx.compose.runtime.MonotonicFrameClock
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.plus
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene
import sbtbiswas.AidenOnTheGo.navigation.AidenPredictiveBackDepth
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.AidenScreenTransitionStyle
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.navigation.ModalUnderlyingDimAlpha
import sbtbiswas.AidenOnTheGo.navigation.ModalUnderlyingScale
import sbtbiswas.AidenOnTheGo.navigation.PredictiveBackGestureState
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
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedModalController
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
            AidenScreen.WorkspaceDetail("ws-1"),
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

    @Test
    fun pushLayerVisualsSuppressesLeadingEdgeShadowDuringPredictiveBackRelease() {
        val unsuppressed = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = true,
            isTarget = false,
            fraction = 0.4f,
            reduceMotion = false,
            suppressLeadingEdgeShadow = false
        )
        assertTrue(unsuppressed.leadingEdgeShadowAlpha > 0f)

        val suppressed = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = true,
            isTarget = false,
            fraction = 0.4f,
            reduceMotion = false,
            suppressLeadingEdgeShadow = true
        )
        assertEquals(0f, suppressed.leadingEdgeShadowAlpha, 0.0001f)
        assertEquals(0f, suppressed.scrimAlpha, 0.0001f)

        val underlying = aidenNavigationLayerVisuals(
            style = AidenScreenTransitionStyle.PUSH,
            isBack = true,
            isTarget = true,
            fraction = 0.4f,
            reduceMotion = false,
            suppressLeadingEdgeShadow = true
        )
        assertTrue(underlying.scrimAlpha > 0f)
        assertEquals(0f, underlying.leadingEdgeShadowAlpha, 0.0001f)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun animatedModalControllerRecoversWhenDismissIsRejectedAndUnmountsWhenAccepted() = runTest {
        val modalScope = CoroutineScope(coroutineContext + SupervisorJob())
        var allowDismiss = false
        var dismissCalls = 0
        val controller = AidenAnimatedModalController(
            initialVisible = false,
            scope = modalScope,
            exitDurationMillis = { 180L },
            onDismissRequest = {
                dismissCalls += 1
                if (allowDismiss) {
                    modalScope.cancel()
                }
            }
        )

        controller.enter()
        assertTrue(controller.visibleState.targetState)
        assertFalse(controller.isDismissing)

        // First dismiss is rejected by the caller (e.g. an in-flight save guard).
        controller.requestDismiss()
        controller.requestDismiss() // Idempotent while dismissing.
        assertTrue(controller.isDismissing)
        assertFalse(controller.visibleState.targetState)
        assertEquals(0, dismissCalls)

        advanceUntilIdle()
        assertEquals(1, dismissCalls)
        assertFalse(controller.isDismissing)
        assertTrue(controller.visibleState.targetState)

        // Second dismiss is accepted and unmounts the modal (cancelling its scope).
        allowDismiss = true
        controller.requestDismiss()
        assertTrue(controller.isDismissing)
        assertFalse(controller.visibleState.targetState)

        advanceUntilIdle()
        assertEquals(2, dismissCalls)
        assertTrue(controller.isDismissing)
        assertFalse(controller.visibleState.targetState)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun animatedModalControllerReduceMotionDismissesSynchronouslyAndRecoversIfRejected() = runTest {
        val modalScope = CoroutineScope(coroutineContext + SupervisorJob())
        var allowDismiss = false
        var dismissCalls = 0
        val controller = AidenAnimatedModalController(
            initialVisible = true,
            scope = modalScope,
            exitDurationMillis = { 0L },
            onDismissRequest = {
                dismissCalls += 1
                if (allowDismiss) {
                    modalScope.cancel()
                }
            }
        )

        // Rejected instant dismiss fires synchronously and then restores visibility.
        controller.requestDismiss()
        assertEquals(1, dismissCalls)
        advanceUntilIdle()
        assertFalse(controller.isDismissing)
        assertTrue(controller.visibleState.targetState)

        // Accepted instant dismiss stays dismissed once the modal scope is cancelled.
        allowDismiss = true
        controller.requestDismiss()
        assertEquals(2, dismissCalls)
        advanceUntilIdle()
        assertTrue(controller.isDismissing)
        assertFalse(controller.visibleState.targetState)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun predictiveBackCancelledSettleRetainsOwnershipUntilFinishedAndCanBeSuperseded() = runTest {
        val frameClock = object : MonotonicFrameClock {
            private var frameTimeNanos = 0L
            override suspend fun <R> withFrameNanos(onFrame: (Long) -> R): R {
                delay(16L)
                frameTimeNanos += 16_000_000L
                return onFrame(frameTimeNanos)
            }
        }
        val hostScope = CoroutineScope(coroutineContext + SupervisorJob() + frameClock)
        try {
            val origin = AidenNavigationScene.Single(AidenScreen.ChatDetail("chat-1"))
            val previous = AidenNavigationScene.Single(AidenScreen.ProductShell)
            val transitionState = SeekableTransitionState<AidenNavigationScene>(origin)
            val gesture = PredictiveBackGestureState()

            gesture.begin(
                key = origin.key,
                edge = BackEventCompat.EDGE_LEFT,
                detailPane = false,
                originSceneKey = origin.key
            )
            gesture.progress.snapTo(0.6f)
            transitionState.seekTo(predictiveBackSeekFraction(0.6f), previous)

            gesture.launchSettleCancelled(hostScope, transitionState, previous) { origin }
            runCurrent()
            advanceTimeBy(48L)
            runCurrent()

            // Mid-settle: gesture keeps ownership and inProgress true so layer visuals do not invert.
            assertTrue(gesture.isSettlingCancel)
            assertTrue(gesture.inProgress)
            assertTrue(gesture.ownsTransition)
            assertEquals(origin.key, gesture.leavingKey)

            advanceUntilIdle()

            // Once settled: state is fully cleared and transition snapped back to origin.
            assertFalse(gesture.isSettlingCancel)
            assertFalse(gesture.inProgress)
            assertFalse(gesture.ownsTransition)
            assertNull(gesture.leavingKey)
            assertEquals(0f, gesture.progress.value, 0.0001f)
            assertEquals(origin, transitionState.currentState)

            // Superseding a cancelled settle with a new gesture cancels the prior job cleanly
            // without the cancelled job's finally block clobbering the new gesture state.
            gesture.begin(
                key = origin.key,
                edge = BackEventCompat.EDGE_LEFT,
                detailPane = false,
                originSceneKey = origin.key
            )
            gesture.progress.snapTo(0.5f)
            transitionState.seekTo(predictiveBackSeekFraction(0.5f), previous)
            val priorJob = gesture.launchSettleCancelled(hostScope, transitionState, previous) { origin }
            runCurrent()
            advanceTimeBy(32L)
            runCurrent()

            val nextOrigin = AidenNavigationScene.Single(AidenScreen.Settings())
            gesture.begin(
                key = nextOrigin.key,
                edge = BackEventCompat.EDGE_RIGHT,
                detailPane = false,
                originSceneKey = nextOrigin.key
            )
            advanceUntilIdle()

            assertTrue(priorJob.isCancelled)
            assertFalse(gesture.isSettlingCancel)
            assertTrue(gesture.inProgress)
            assertTrue(gesture.ownsTransition)
            assertEquals(nextOrigin.key, gesture.leavingKey)
            assertEquals(nextOrigin.key, gesture.originSceneKey)
        } finally {
            hostScope.cancel()
        }
    }
}
