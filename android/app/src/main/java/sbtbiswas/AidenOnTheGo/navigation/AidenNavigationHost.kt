package sbtbiswas.AidenOnTheGo.navigation

import androidx.activity.BackEventCompat
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.SeekableTransitionState
import androidx.compose.animation.core.rememberTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.Stable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.currentAidenAdaptiveLayout
import kotlin.math.roundToInt

/** Owns the saveable back stack and the per-entry UI state of the screens on it. */
@Stable
class AidenNavigator internal constructor(
    private val state: MutableState<AidenNavigationStack>,
    internal val entryStates: SaveableStateHolder
) {
    val stack: AidenNavigationStack get() = state.value

    /** Whether the most recent change removed screens, which picks the transition direction. */
    var isNavigatingBack by mutableStateOf(false)
        private set

    fun navigate(next: AidenNavigationStack) {
        val previous = state.value
        if (next == previous) return
        next.discardedFrom(previous).forEach { entryStates.removeState(it.stateKey) }
        isNavigatingBack = next.isBackFrom(previous)
        state.value = next
    }

    fun push(screen: AidenScreen) = navigate(stack.push(screen))

    /**
     * Opens [screen] from the product shell. On a phone the shell is only visible at the
     * root, so this is a push; beside a detail pane it replaces whatever the pane held
     * instead of stacking on top of it.
     */
    fun openFromShell(screen: AidenScreen) = navigate(stack.resetTo(screen))

    fun back() {
        stack.pop()?.let(::navigate)
    }
}

@Composable
fun rememberAidenNavigator(): AidenNavigator {
    val state = rememberSaveable(stateSaver = AidenNavigationStack.Saver) {
        mutableStateOf(AidenNavigationStack.Root)
    }
    val entryStates = rememberSaveableStateHolder()
    return remember(state, entryStates) { AidenNavigator(state, entryStates) }
}

/**
 * Hosts the current screen. System back (including the predictive gesture)
 * pops one screen; at the root it falls through so the app can close. Screens
 * with their own in-screen back targets register a [androidx.activity.compose.BackHandler],
 * which takes precedence while it is enabled.
 *
 * Pushes and pops use iOS-parity full-width layered slides: the incoming screen
 * slides in over the full width on top while the underlying screen stays opaque
 * and glides gently into a `-28%` parallax with a subtle dimming veil. Modal
 * covers (`PairDesktop`, `BotEditor`, `LiveVoice`) rise from the bottom and
 * dismiss downward; `Search` slides from the trailing edge with opacity. A
 * predictive back gesture scrubs the pop seamlessly with opaque parallax under
 * the receding card. Cancelling settles back; releasing finishes that same
 * transition rather than starting a new one, so neither screen is recreated.
 *
 * On expanded windows the shell and the chats it opened share the window as a
 * list-detail layout (see [aidenNavigationScene]); chat changes then animate, and
 * predictive back scrubs, inside the detail pane while the shell stays put.
 */
/** Whether [AidenNavigationHost] handles system back presses right now. */
internal fun aidenNavigationHostBackEnabled(
    backEnabled: Boolean,
    canPop: Boolean
): Boolean = backEnabled && canPop

@Composable
fun AidenNavigationHost(
    navigator: AidenNavigator,
    reduceMotion: Boolean,
    modifier: Modifier = Modifier,
    backEnabled: Boolean = true,
    content: @Composable (AidenScreen) -> Unit
) {
    val adaptiveLayout = currentAidenAdaptiveLayout()
    val scene = aidenNavigationScene(navigator.stack, adaptiveLayout)
    val sceneState = remember { SeekableTransitionState(scene) }
    val sceneTransition = rememberTransition(sceneState, label = "ScreenTransition")
    // The detail pane keeps its last chat while another scene covers the window, so
    // returning to the list-detail layout shows it without a second transition.
    val detailState = remember { SeekableTransitionState((scene as? AidenNavigationScene.ListDetail)?.detail) }
    val detailTransition = rememberTransition(detailState, label = "DetailPaneTransition")
    val gesture = remember { PredictiveBackGestureState() }
    val scope = rememberCoroutineScope()
    val currentReduceMotion by rememberUpdatedState(reduceMotion)
    val currentAdaptiveLayout by rememberUpdatedState(adaptiveLayout)

    val settledAdaptiveLayout = remember { arrayOf(adaptiveLayout) }
    LaunchedEffect(scene) {
        // A live back gesture owns the transitions and settles them itself; animating
        // here would retarget a transition away from the screen it is revealing. If a
        // cancelled gesture is still settling back to its origin and a new committed
        // scene supersedes it, cancel the settle cleanly instead of racing.
        if (gesture.ownsTransition) {
            if (gesture.isSettlingCancel && scene.key != gesture.originSceneKey) {
                val wasInDetailPane = gesture.inDetailPane
                gesture.cancelPendingSettle()
                gesture.progress.snapTo(0f)
                if (wasInDetailPane) {
                    detailState.snapTo(detailState.currentState)
                }
            } else {
                return@LaunchedEffect
            }
        }
        // A resized window (a fold opening, split screen) relayouts in place rather
        // than sliding as if the user had navigated.
        val resized = settledAdaptiveLayout[0] != adaptiveLayout
        settledAdaptiveLayout[0] = adaptiveLayout
        val style = aidenSceneTransitionStyle(sceneState.currentState, scene, navigator.isNavigatingBack)
        // Also finishes a released back gesture from wherever the finger left it.
        sceneState.settleTo(scene, currentReduceMotion || resized, aidenTransitionDurationMillis(style))
        if (!gesture.inProgress && !gesture.inDetailPane) gesture.reset()
    }
    val listDetail = scene as? AidenNavigationScene.ListDetail
    LaunchedEffect(listDetail) {
        if (listDetail == null) return@LaunchedEffect
        if (gesture.ownsTransition) {
            if (
                gesture.isSettlingCancel &&
                gesture.inDetailPane &&
                listDetail.detail?.stateKey != gesture.originDetailKey
            ) {
                gesture.cancelPendingSettle()
                gesture.progress.snapTo(0f)
            } else {
                return@LaunchedEffect
            }
        }
        // Entering the layout (a pop back to it, or the window widening) shows the
        // chat at once; only changes within the layout animate in the pane.
        val entering = sceneState.currentState !is AidenNavigationScene.ListDetail
        detailState.settleTo(
            listDetail.detail,
            currentReduceMotion || entering,
            aidenTransitionDurationMillis(AidenScreenTransitionStyle.PUSH)
        )
        if (!gesture.inProgress && gesture.inDetailPane) gesture.reset()
    }

    PredictiveBackHandler(enabled = aidenNavigationHostBackEnabled(backEnabled, navigator.stack.canPop)) { events ->
        val origin = navigator.stack
        val from = aidenNavigationScene(origin, currentAdaptiveLayout)
        val to = origin.pop()?.let { aidenNavigationScene(it, currentAdaptiveLayout) }
        // Popping a chat inside the list-detail layout scrubs the detail pane alone.
        val inPane = from is AidenNavigationScene.ListDetail && to is AidenNavigationScene.ListDetail
        val fromDetail = (from as? AidenNavigationScene.ListDetail)?.detail
        val toDetail = (to as? AidenNavigationScene.ListDetail)?.detail
        var seeking = false
        try {
            events.collect { event ->
                if (to == null || currentReduceMotion) return@collect
                if (!seeking) {
                    seeking = true
                    gesture.cancelPendingSettle()
                    gesture.ownsTransition = true
                    // A gesture can start before the push that opened this screen has
                    // finished (or even started) animating. Land that push first so the
                    // gesture scrubs from the current screen towards the one below it.
                    sceneState.landOn(from)
                    if (inPane) detailState.landOn(fromDetail)
                    val leavingKey = if (inPane) fromDetail?.stateKey ?: from.key else from.key
                    gesture.begin(
                        key = leavingKey,
                        edge = event.swipeEdge,
                        detailPane = inPane,
                        originSceneKey = from.key,
                        originDetailKey = if (inPane) fromDetail?.stateKey else null
                    )
                }
                gesture.progress.snapTo(event.progress)
                val fraction = predictiveBackSeekFraction(event.progress)
                if (inPane) detailState.seekTo(fraction, toDetail) else sceneState.seekTo(fraction, to)
            }
            gesture.inProgress = false
            gesture.ownsTransition = false
            if (navigator.stack == origin) {
                navigator.back()
            } else if (seeking) {
                // Something else navigated mid-gesture; its own transition was held back above.
                scope.launch {
                    val now = aidenNavigationScene(navigator.stack, currentAdaptiveLayout)
                    val style = aidenSceneTransitionStyle(sceneState.currentState, now, navigator.isNavigatingBack)
                    sceneState.settleTo(now, currentReduceMotion, aidenTransitionDurationMillis(style))
                    if (now is AidenNavigationScene.ListDetail) detailState.snapTo(now.detail)
                    gesture.reset()
                }
            }
        } catch (cancelled: CancellationException) {
            if (seeking && to != null) {
                // Keep gesture.inProgress and gesture.ownsTransition true until settleCancelled
                // finishes so layer visuals/style stay oriented and later navigations supersede
                // rather than racing. The handler's job is cancelled, so settle on the host scope.
                if (inPane) {
                    gesture.launchSettleCancelled(scope, detailState, toDetail) {
                        (aidenNavigationScene(navigator.stack, currentAdaptiveLayout) as? AidenNavigationScene.ListDetail)?.detail
                    }
                } else {
                    gesture.launchSettleCancelled(scope, sceneState, to) {
                        aidenNavigationScene(navigator.stack, currentAdaptiveLayout)
                    }
                }
            } else {
                gesture.inProgress = false
                gesture.ownsTransition = false
            }
            throw cancelled
        }
    }

    @Composable
    fun Entry(screen: AidenScreen) {
        navigator.entryStates.SaveableStateProvider(screen.stateKey) {
            // A screen revealed by a back gesture, or still animating out, is composed
            // but not yet (or no longer) the committed destination.
            CompositionLocalProvider(LocalAidenIsCommittedDestination provides (screen.stateKey in scene.screenKeys)) {
                content(screen)
            }
        }
    }

    val layoutDirection = LocalLayoutDirection.current

    sceneTransition.AnimatedContent(
        modifier = modifier.background(AidenTheme.palette.canvas),
        contentKey = { it.key },
        transitionSpec = {
            val isBack = navigator.isNavigatingBack || (gesture.inProgress && !gesture.inDetailPane)
            val style = aidenSceneTransitionStyle(initialState, targetState, isBack)
            when {
                reduceMotion -> ContentTransform(EnterTransition.None, ExitTransition.None, sizeTransform = null)
                gesture.inProgress && !gesture.inDetailPane -> predictiveBackTransform(style, layoutDirection)
                else -> aidenScreenContentTransform(style = style, forward = !isBack, layoutDirection = layoutDirection)
            }
        }
    ) { shown ->
        // A screen moving between layouts (the window widened or narrowed) is composed
        // only by the layout it is moving to: one saved-state key, one composition.
        val target = sceneTransition.targetState
        val composes = { key: String -> shown.key == target.key || key !in target.screenKeys }
        val isSceneBack = navigator.isNavigatingBack || (gesture.inProgress && !gesture.inDetailPane)
        val sceneStyle = aidenSceneTransitionStyle(sceneTransition.currentState, target, isSceneBack)
        Box(
            modifier = Modifier
                .navigationTransitionLayerVisuals(
                    transitionState = sceneState,
                    style = sceneStyle,
                    isBack = isSceneBack,
                    isTarget = shown.key == target.key,
                    reduceMotion = reduceMotion,
                    suppressLeadingEdgeShadow = {
                        gesture.leavingKey == shown.key && gesture.progress.value > 0f
                    }
                )
                .predictiveBackDepth(gesture, shown.key, reduceMotion),
            propagateMinConstraints = true
        ) {
            when (shown) {
                is AidenNavigationScene.Single -> if (composes(shown.screen.stateKey)) Entry(shown.screen)
                is AidenNavigationScene.ListDetail -> Row(Modifier.fillMaxSize()) {
                    Box(Modifier.width(AidenListPaneWidth).fillMaxHeight(), propagateMinConstraints = true) {
                        if (composes(AidenScreen.ProductShell.stateKey)) {
                            // The list beside an open chat treats that chat as read in place.
                            CompositionLocalProvider(
                                LocalAidenOpenChatId provides shown.detail?.chatId
                            ) {
                                Entry(AidenScreen.ProductShell)
                            }
                        }
                    }
                    VerticalDivider(color = AidenTheme.palette.raised)
                    detailTransition.AnimatedContent(
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxHeight()
                            .clipToBounds(),
                        contentKey = { it?.stateKey ?: DetailPlaceholderKey },
                        transitionSpec = {
                            val isPaneBack = navigator.isNavigatingBack || (gesture.inProgress && gesture.inDetailPane)
                            when {
                                reduceMotion -> ContentTransform(EnterTransition.None, ExitTransition.None, sizeTransform = null)
                                gesture.inProgress && gesture.inDetailPane -> predictiveBackTransform(
                                    AidenScreenTransitionStyle.PUSH,
                                    layoutDirection
                                )
                                else -> aidenScreenContentTransform(
                                    style = AidenScreenTransitionStyle.PUSH,
                                    forward = !isPaneBack,
                                    layoutDirection = layoutDirection
                                )
                            }
                        }
                    ) { detail ->
                        val isPaneBack = navigator.isNavigatingBack || (gesture.inProgress && gesture.inDetailPane)
                        val detailTargetKey = detailTransition.targetState?.stateKey ?: DetailPlaceholderKey
                        val detailShownKey = detail?.stateKey ?: DetailPlaceholderKey
                        if (detail == null) {
                            Box(
                                modifier = Modifier.navigationTransitionLayerVisuals(
                                    transitionState = detailState,
                                    style = AidenScreenTransitionStyle.PUSH,
                                    isBack = isPaneBack,
                                    isTarget = detailShownKey == detailTargetKey,
                                    reduceMotion = reduceMotion
                                ),
                                propagateMinConstraints = true
                            ) {
                                AidenDetailPlaceholder()
                            }
                        } else if (composes(detail.stateKey)) {
                            Box(
                                modifier = Modifier
                                    .navigationTransitionLayerVisuals(
                                        transitionState = detailState,
                                        style = AidenScreenTransitionStyle.PUSH,
                                        isBack = isPaneBack,
                                        isTarget = detailShownKey == detailTargetKey,
                                        reduceMotion = reduceMotion,
                                        suppressLeadingEdgeShadow = {
                                            gesture.leavingKey == detail.stateKey && gesture.progress.value > 0f
                                        }
                                    )
                                    .predictiveBackDepth(gesture, detail.stateKey, reduceMotion),
                                propagateMinConstraints = true
                            ) {
                                // The list pane already leads back from the chat it opened.
                                CompositionLocalProvider(
                                    LocalAidenShowsUpNavigation provides !navigator.stack.opensFromShell(detail)
                                ) {
                                    Entry(detail)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/**
 * False while a screen sits in a pane whose neighbour already leads back (the chat
 * beside the shell's list), so it hides its own up/back arrow. System back still
 * pops it.
 */
val LocalAidenShowsUpNavigation = compositionLocalOf { true }

/** The chat open in the detail pane beside the list, or null when no chat sits beside it. */
val LocalAidenOpenChatId = compositionLocalOf<String?> { null }

/**
 * True only for a screen that belongs to the committed navigation stack. Side effects that
 * mean "the user is looking at this" (marking a chat read, quieting its notification) must
 * wait for it, since predictive back composes the previous screen before the pop commits.
 */
val LocalAidenIsCommittedDestination = compositionLocalOf { true }

/** M3 list pane width beside a detail pane. */
val AidenListPaneWidth = 360.dp

private const val DetailPlaceholderKey = "detail-placeholder"

@Composable
private fun AidenDetailPlaceholder() {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        AidenEmptyState(
            icon = Icons.Outlined.ChatBubbleOutline,
            title = stringResource(R.string.navigation_detail_placeholder_title),
            body = stringResource(R.string.navigation_detail_placeholder_body)
        )
    }
}

/**
 * Animates (or, with [snap], jumps) to [target] unless already settled there.
 *
 * When starting a brand-new transition (`currentState != target && targetState != target`),
 * stages [target] at `fraction = 0f` and waits one Choreographer frame so initial
 * composition, measurement, and layout of heavier screens (such as chat transcripts or
 * the product shell) finish before the animation clock starts ticking — preventing a
 * first-frame layout spike from consuming the entire transition duration in one jump.
 */
private suspend fun <S> SeekableTransitionState<S>.settleTo(
    target: S,
    snap: Boolean,
    durationMillis: Int = AidenMotion.SmoothDurationMillis
) {
    if (snap) {
        snapTo(target)
    } else {
        if (currentState != target && targetState != target) {
            seekTo(0f, target)
            withFrameNanos {}
        }
        animateTo(target, tween(durationMillis, easing = AidenMotion.SmoothEasing))
    }
}

/** Lands any in-flight transition on [state] so a gesture can scrub from it. */
private suspend fun <S> SeekableTransitionState<S>.landOn(state: S) {
    if (currentState != state || targetState != state) snapTo(state)
}

/** Underlying horizontal parallax distance during layered push/pop transitions. */
internal const val PushParallaxFraction = 0.28f

/** Underlying horizontal parallax distance during predictive back gestures. */
internal const val PredictiveBackParallaxFraction = 0.20f

/** Underlying screen scale while a modal cover rises or dismisses above it. */
internal const val ModalUnderlyingScale = 0.97f

/** Search overlay horizontal travel fraction (matches iOS trailing slide + opacity). */
internal const val SearchOverlaySlideFraction = 1f / 3f

/** Max dimming alpha applied over the underlying screen during push/pop transitions. */
internal const val PushUnderlyingDimAlpha = 0.12f

/** Max dimming alpha applied over the underlying screen behind a modal cover. */
internal const val ModalUnderlyingDimAlpha = 0.18f

/** Width of the subtle leading-edge shadow cast by the sliding top screen. */
private val PushLeadingEdgeShadowWidth = 14.dp

/** Transition duration in milliseconds for [style]. */
internal fun aidenTransitionDurationMillis(style: AidenScreenTransitionStyle): Int = when (style) {
    AidenScreenTransitionStyle.PUSH -> AidenMotion.SmoothDurationMillis
    AidenScreenTransitionStyle.MODAL_COVER -> AidenMotion.ModalDurationMillis
    AidenScreenTransitionStyle.SEARCH_OVERLAY -> AidenMotion.SmoothDurationMillis
}

/**
 * Portion of the pop transition a predictive back gesture scrubs before release:
 * enough to reveal the screen underneath with parallax while the departing screen
 * stays opaque so it reads as a card being pulled away.
 */
const val PredictiveBackSeekLimit = 0.35f

/** Transition fraction for a predictive back gesture at [progress] (0..1). */
fun predictiveBackSeekFraction(progress: Float): Float = progress.coerceIn(0f, 1f) * PredictiveBackSeekLimit

/**
 * Builds the iOS-parity layered [ContentTransform] for [style] and direction [forward].
 *
 * Child animations run linearly in transition time so `SeekableTransitionState` applies
 * [AidenMotion.SmoothEasing] smoothly to the whole transition and predictive back can
 * scrub linearly with the finger. Neither screen fades through blank canvas.
 *
 * Uses [slideInHorizontally]/[slideOutHorizontally]/[slideInVertically]/[slideOutVertically]
 * directly on each screen's own measured bounds instead of `slideIntoContainer`/
 * `slideOutOfContainer`, because `slideOutOfContainer` reads `targetSizeMap[targetState]`
 * which can still be `IntSize.Zero` on frame 0 of a pop (producing a 0px slide), and
 * pairs `PUSH` with an imperceptible opaque alpha animation (`0.999f`) so
 * `SeekableTransitionState` sees a non-zero `totalDurationNanos` immediately after
 * composition.
 */
private fun aidenScreenContentTransform(
    style: AidenScreenTransitionStyle,
    forward: Boolean,
    layoutDirection: LayoutDirection
): ContentTransform {
    val durationMillis = aidenTransitionDurationMillis(style)
    val dir = if (layoutDirection == LayoutDirection.Rtl) -1 else 1
    return when (style) {
        AidenScreenTransitionStyle.PUSH -> if (forward) {
            ContentTransform(
                targetContentEnter = slideInHorizontally(
                    animationSpec = tween(durationMillis, easing = LinearEasing)
                ) { fullWidth -> dir * fullWidth } + fadeIn(
                    animationSpec = tween(durationMillis, easing = LinearEasing),
                    initialAlpha = 0.999f
                ),
                initialContentExit = slideOutHorizontally(
                    animationSpec = tween(durationMillis, easing = LinearEasing)
                ) { fullWidth -> -dir * (fullWidth * PushParallaxFraction).roundToInt() } + fadeOut(
                    animationSpec = tween(durationMillis, easing = LinearEasing),
                    targetAlpha = 0.999f
                ),
                targetContentZIndex = 1f,
                sizeTransform = null
            )
        } else {
            ContentTransform(
                targetContentEnter = slideInHorizontally(
                    animationSpec = tween(durationMillis, easing = LinearEasing)
                ) { fullWidth -> -dir * (fullWidth * PushParallaxFraction).roundToInt() } + fadeIn(
                    animationSpec = tween(durationMillis, easing = LinearEasing),
                    initialAlpha = 0.999f
                ),
                initialContentExit = slideOutHorizontally(
                    animationSpec = tween(durationMillis, easing = LinearEasing)
                ) { fullWidth -> dir * fullWidth } + fadeOut(
                    animationSpec = tween(durationMillis, easing = LinearEasing),
                    targetAlpha = 0.999f
                ),
                targetContentZIndex = -1f,
                sizeTransform = null
            )
        }

        AidenScreenTransitionStyle.MODAL_COVER -> if (forward) {
            ContentTransform(
                targetContentEnter = slideInVertically(
                    animationSpec = tween(durationMillis, easing = LinearEasing)
                ) { fullHeight -> fullHeight },
                initialContentExit = scaleOut(
                    animationSpec = tween(durationMillis, easing = LinearEasing),
                    targetScale = ModalUnderlyingScale
                ),
                targetContentZIndex = 1f,
                sizeTransform = null
            )
        } else {
            ContentTransform(
                targetContentEnter = scaleIn(
                    animationSpec = tween(durationMillis, easing = LinearEasing),
                    initialScale = ModalUnderlyingScale
                ),
                initialContentExit = slideOutVertically(
                    animationSpec = tween(durationMillis, easing = LinearEasing)
                ) { fullHeight -> fullHeight },
                targetContentZIndex = -1f,
                sizeTransform = null
            )
        }

        AidenScreenTransitionStyle.SEARCH_OVERLAY -> {
            val fadeMillis = (durationMillis * 0.65f).roundToInt()
            if (forward) {
                ContentTransform(
                    targetContentEnter = slideInHorizontally(
                        animationSpec = tween(durationMillis, easing = LinearEasing)
                    ) { fullWidth -> dir * (fullWidth * SearchOverlaySlideFraction).roundToInt() } + fadeIn(
                        tween(fadeMillis, easing = LinearEasing)
                    ),
                    initialContentExit = fadeOut(
                        tween(durationMillis, easing = LinearEasing),
                        targetAlpha = 0.96f
                    ),
                    targetContentZIndex = 1f,
                    sizeTransform = null
                )
            } else {
                ContentTransform(
                    targetContentEnter = fadeIn(
                        tween(durationMillis, easing = LinearEasing),
                        initialAlpha = 0.96f
                    ),
                    initialContentExit = slideOutHorizontally(
                        animationSpec = tween(durationMillis, easing = LinearEasing)
                    ) { fullWidth -> dir * (fullWidth * SearchOverlaySlideFraction).roundToInt() } + fadeOut(
                        tween(fadeMillis, easing = LinearEasing)
                    ),
                    targetContentZIndex = -1f,
                    sizeTransform = null
                )
            }
        }
    }
}

/**
 * The pop a predictive back gesture scrubs. The underlying screen stays opaque from the
 * first pixel and glides smoothly from `-20%` parallax (or scales from `0.97f` behind a
 * modal cover), while the departing card shrinks/shifts via [predictiveBackDepth] and
 * slides cleanly off upon release.
 */
private fun predictiveBackTransform(
    style: AidenScreenTransitionStyle,
    layoutDirection: LayoutDirection
): ContentTransform {
    val durationMillis = aidenTransitionDurationMillis(style)
    val scrubbedMillis = (durationMillis * PredictiveBackSeekLimit).roundToInt()
    val releaseMillis = (durationMillis - scrubbedMillis).coerceAtLeast(1)
    val dir = if (layoutDirection == LayoutDirection.Rtl) -1 else 1
    return when (style) {
        AidenScreenTransitionStyle.MODAL_COVER -> ContentTransform(
            targetContentEnter = scaleIn(
                animationSpec = tween(durationMillis, easing = LinearEasing),
                initialScale = ModalUnderlyingScale
            ),
            initialContentExit = slideOutVertically(
                animationSpec = tween(releaseMillis, delayMillis = scrubbedMillis, easing = LinearEasing)
            ) { fullHeight -> fullHeight },
            targetContentZIndex = -1f,
            sizeTransform = null
        )

        AidenScreenTransitionStyle.SEARCH_OVERLAY -> ContentTransform(
            targetContentEnter = fadeIn(
                tween(durationMillis, easing = LinearEasing),
                initialAlpha = 0.96f
            ),
            initialContentExit = slideOutHorizontally(
                animationSpec = tween(releaseMillis, delayMillis = scrubbedMillis, easing = LinearEasing)
            ) { fullWidth -> dir * (fullWidth * SearchOverlaySlideFraction).roundToInt() } + fadeOut(
                tween(releaseMillis, delayMillis = scrubbedMillis, easing = LinearEasing)
            ),
            targetContentZIndex = -1f,
            sizeTransform = null
        )

        AidenScreenTransitionStyle.PUSH -> ContentTransform(
            targetContentEnter = slideInHorizontally(
                animationSpec = tween(durationMillis, easing = LinearEasing)
            ) { fullWidth -> -dir * (fullWidth * PredictiveBackParallaxFraction).roundToInt() } + fadeIn(
                animationSpec = tween(durationMillis, easing = LinearEasing),
                initialAlpha = 0.999f
            ),
            initialContentExit = slideOutHorizontally(
                animationSpec = tween(releaseMillis, delayMillis = scrubbedMillis, easing = LinearEasing)
            ) { fullWidth -> dir * fullWidth } + fadeOut(
                animationSpec = tween(releaseMillis, delayMillis = scrubbedMillis, easing = LinearEasing),
                targetAlpha = 0.999f
            ),
            // The previous screen is revealed underneath the one being pulled away.
            targetContentZIndex = -1f,
            sizeTransform = null
        )
    }
}

/** Layer-level dimming scrim and leading-edge separation shadow during transitions. */
internal data class AidenNavigationLayerVisuals(
    val scrimAlpha: Float = 0f,
    val leadingEdgeShadowAlpha: Float = 0f
)

/**
 * Pure computation of the dimming scrim over the lower layer and the leading-edge shadow
 * on the upper layer for a transition at [fraction] (`0f..1f`).
 */
internal fun aidenNavigationLayerVisuals(
    style: AidenScreenTransitionStyle,
    isBack: Boolean,
    isTarget: Boolean,
    fraction: Float,
    reduceMotion: Boolean,
    suppressLeadingEdgeShadow: Boolean = false
): AidenNavigationLayerVisuals {
    if (reduceMotion) return AidenNavigationLayerVisuals()
    val p = fraction.coerceIn(0f, 1f)
    if (p <= 0f || p >= 1f) return AidenNavigationLayerVisuals()
    // Forward: target sits above initial. Back: initial sits above target.
    val isTopLayer = if (isBack) !isTarget else isTarget
    return when (style) {
        AidenScreenTransitionStyle.PUSH -> if (isTopLayer) {
            if (suppressLeadingEdgeShadow) {
                AidenNavigationLayerVisuals()
            } else {
                val shadowStrength = if (isBack) 1f - p else 1f - (p * 0.55f)
                AidenNavigationLayerVisuals(
                    leadingEdgeShadowAlpha = (0.14f * shadowStrength).coerceIn(0f, 0.14f)
                )
            }
        } else {
            val dimProgress = if (isBack) 1f - p else p
            AidenNavigationLayerVisuals(scrimAlpha = PushUnderlyingDimAlpha * dimProgress)
        }

        AidenScreenTransitionStyle.MODAL_COVER -> if (isTopLayer) {
            AidenNavigationLayerVisuals()
        } else {
            val dimProgress = if (isBack) 1f - p else p
            AidenNavigationLayerVisuals(scrimAlpha = ModalUnderlyingDimAlpha * dimProgress)
        }

        AidenScreenTransitionStyle.SEARCH_OVERLAY -> AidenNavigationLayerVisuals()
    }
}

/**
 * Draws the subtle underlying dimming veil and leading-edge shadow in the draw phase so
 * transition frames never recompose screen content.
 */
private fun <S> Modifier.navigationTransitionLayerVisuals(
    transitionState: SeekableTransitionState<S>,
    style: AidenScreenTransitionStyle,
    isBack: Boolean,
    isTarget: Boolean,
    reduceMotion: Boolean,
    suppressLeadingEdgeShadow: () -> Boolean = { false }
): Modifier = drawWithContent {
    val visuals = if (transitionState.currentState == transitionState.targetState) {
        AidenNavigationLayerVisuals()
    } else {
        aidenNavigationLayerVisuals(
            style = style,
            isBack = isBack,
            isTarget = isTarget,
            fraction = transitionState.fraction,
            reduceMotion = reduceMotion,
            suppressLeadingEdgeShadow = suppressLeadingEdgeShadow()
        )
    }
    if (visuals.leadingEdgeShadowAlpha > 0f) {
        val shadowWidth = PushLeadingEdgeShadowWidth.toPx()
        val isRtl = layoutDirection == LayoutDirection.Rtl
        val shadowStartX = if (isRtl) size.width else -shadowWidth
        val shadowColors = if (isRtl) {
            listOf(Color.Black.copy(alpha = visuals.leadingEdgeShadowAlpha), Color.Transparent)
        } else {
            listOf(Color.Transparent, Color.Black.copy(alpha = visuals.leadingEdgeShadowAlpha))
        }
        drawRect(
            brush = Brush.horizontalGradient(
                colors = shadowColors,
                startX = shadowStartX,
                endX = shadowStartX + shadowWidth
            ),
            topLeft = Offset(shadowStartX, 0f),
            size = Size(shadowWidth, size.height)
        )
    }
    drawContent()
    if (visuals.scrimAlpha > 0f) {
        drawRect(color = Color.Black.copy(alpha = visuals.scrimAlpha))
    }
}

/** Gesture-driven visuals for the screen a predictive back gesture is pulling away. */
@Stable
internal class PredictiveBackGestureState {
    val progress = Animatable(0f)
    var leavingKey by mutableStateOf<String?>(null)
        private set
    var swipeEdge by mutableIntStateOf(BackEventCompat.EDGE_LEFT)
        private set
    var inProgress by mutableStateOf(false)

    /** While true, stack changes do not start their own transition; the gesture settles it. */
    var ownsTransition = false

    /** Whether the gesture scrubs the detail pane's transition rather than the whole window's. */
    var inDetailPane by mutableStateOf(false)
        private set

    /** Origin scene key when the active or settling gesture began. */
    var originSceneKey: String? = null
        private set

    /** Origin detail key when a detail-pane gesture began. */
    var originDetailKey: String? = null
        private set

    private var cancelSettleJob: Job? = null

    val isSettlingCancel: Boolean
        get() = cancelSettleJob?.isActive == true

    fun cancelPendingSettle() {
        val job = cancelSettleJob
        cancelSettleJob = null
        job?.cancel()
        inProgress = false
        ownsTransition = false
        leavingKey = null
        originSceneKey = null
        originDetailKey = null
    }

    fun begin(
        key: String,
        edge: Int,
        detailPane: Boolean,
        originSceneKey: String = key,
        originDetailKey: String? = if (detailPane) key else null
    ) {
        cancelPendingSettle()
        leavingKey = key
        swipeEdge = edge
        inDetailPane = detailPane
        this.originSceneKey = originSceneKey
        this.originDetailKey = originDetailKey
        inProgress = true
        ownsTransition = true
    }

    suspend fun reset() {
        cancelPendingSettle()
        progress.snapTo(0f)
        leavingKey = null
        originSceneKey = null
        originDetailKey = null
    }

    /** Launches [settleCancelled] on [scope], retaining gesture ownership until settled or superseded. */
    fun <S> launchSettleCancelled(
        scope: CoroutineScope,
        transitionState: SeekableTransitionState<S>,
        previous: S,
        current: () -> S
    ): Job {
        cancelSettleJob?.cancel()
        lateinit var job: Job
        job = scope.launch(start = CoroutineStart.LAZY) {
            try {
                settleCancelled(transitionState, previous, current)
            } finally {
                if (cancelSettleJob === job) {
                    cancelSettleJob = null
                    inProgress = false
                    ownsTransition = false
                    leavingKey = null
                    originSceneKey = null
                    originDetailKey = null
                }
            }
        }
        cancelSettleJob = job
        job.start()
        return job
    }

    /** Scrubs a cancelled gesture back to rest, then drops the revealed screen. */
    private suspend fun <S> settleCancelled(
        transitionState: SeekableTransitionState<S>,
        previous: S,
        current: () -> S
    ) {
        coroutineScope {
            val scrub = launch {
                snapshotFlow { progress.value }.collect {
                    transitionState.seekTo(predictiveBackSeekFraction(it), previous)
                }
            }
            progress.animateTo(0f, tween(AidenMotion.ShortDurationMillis, easing = AidenMotion.SmoothEasing))
            scrub.cancel()
        }
        transitionState.snapTo(current())
    }
}

private fun Modifier.predictiveBackDepth(
    gesture: PredictiveBackGestureState,
    key: String,
    reduceMotion: Boolean
): Modifier = graphicsLayer {
    // Read inside the layer block so gesture frames redraw without recomposing the screen.
    if (gesture.leavingKey != key) return@graphicsLayer
    val progress = gesture.progress.value
    val depth = predictiveBackDepth(progress, reduceMotion)
    scaleX = depth.scale
    scaleY = depth.scale
    translationX = predictiveBackShift(
        progress = progress,
        widthPx = size.width,
        edgeMarginPx = PredictiveBackEdgeMargin.toPx(),
        swipeEdge = gesture.swipeEdge,
        reduceMotion = reduceMotion
    )
    if (depth.cornerRadius > 0.dp) {
        // The departing screen detaches as a rounded, softly elevated surface.
        shape = RoundedCornerShape(depth.cornerRadius)
        clip = true
        shadowElevation = depth.shadowElevation.toPx()
    }
}

/** Gap M3 keeps between a fully pulled predictive back surface and the screen edge. */
private val PredictiveBackEdgeMargin = 8.dp

/** Visual depth of the receding screen during a predictive back gesture. */
data class AidenPredictiveBackDepth(
    val scale: Float,
    val cornerRadius: Dp,
    val shadowElevation: Dp
)

/**
 * Maps predictive back [progress] (0..1) to scale, corner radius, and shadow. The
 * screen settles at the M3 90% scale. Reduced motion keeps the screen still and square.
 */
fun predictiveBackDepth(progress: Float, reduceMotion: Boolean): AidenPredictiveBackDepth {
    val p = progress.coerceIn(0f, 1f)
    if (reduceMotion || p == 0f) return AidenPredictiveBackDepth(1f, 0.dp, 0.dp)
    return AidenPredictiveBackDepth(
        scale = 1f - 0.1f * p,
        cornerRadius = (28f * p).dp,
        shadowElevation = (16f * p).dp
    )
}

/**
 * Horizontal shift, in pixels, of the receding screen: it follows the finger away from
 * the edge the gesture started on, up to a twentieth of its width less [edgeMarginPx],
 * per M3 predictive back. A gesture without an edge only shrinks the screen.
 */
fun predictiveBackShift(
    progress: Float,
    widthPx: Float,
    edgeMarginPx: Float,
    swipeEdge: Int,
    reduceMotion: Boolean
): Float {
    if (reduceMotion) return 0f
    val direction = when (swipeEdge) {
        BackEventCompat.EDGE_LEFT -> 1f
        BackEventCompat.EDGE_RIGHT -> -1f
        else -> return 0f
    }
    val maxShift = (widthPx / 20f - edgeMarginPx).coerceAtLeast(0f)
    return direction * maxShift * progress.coerceIn(0f, 1f)
}
