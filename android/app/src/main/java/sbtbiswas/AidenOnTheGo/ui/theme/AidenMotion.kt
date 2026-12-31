package sbtbiswas.AidenOnTheGo.ui.theme

import android.provider.Settings
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.Easing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.SpringSpec
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MonotonicFrameClock
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.yield
import kotlin.coroutines.coroutineContext
import kotlin.math.pow

/**
 * Aiden motion tokens.
 *
 * Spatial movement (slides, scale, size/shape morphs, drag settle) keeps Material 3
 * Expressive springs. Non-spatial changes (fades, color/opacity crossfades, short state
 * swaps) use the Untitled duration/easing tokens shared with the desktop renderer
 * (`--motion-duration` 200ms and the large 360ms step).
 *
 * The raw springs stay available for call sites that need a [SpringSpec]. UI code should
 * prefer the reduce-motion-aware variants ([spatial], [nonSpatial], [short], [long],
 * [snappy], [bouncy]), which collapse to [snap] when [aidenReduceMotion] is true.
 */
object AidenMotion {
    /** Untitled short step: 200ms, `cubic-bezier(0.16, 1, 0.3, 1)`. */
    const val ShortDurationMillis = 200

    /** Untitled long step: 360ms, `cubic-bezier(0.22, 1, 0.36, 1)`. */
    const val LongDurationMillis = 360

    /** iOS-matched `.smooth(duration: 0.32)` navigation and transition step. */
    const val SmoothDurationMillis = 320

    /** iOS-matched modal cover and dialog presentation step. */
    const val ModalDurationMillis = 340

    /** iOS-matched `AidenTabDeckMotion.fade` (`0.16s`) tab crossfade step. */
    const val TabCrossfadeDurationMillis = 160

    val StandardEasing: Easing = CubicBezierEasing(0.16f, 1f, 0.3f, 1f)
    val EmphasizedEasing: Easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)

    /** iOS `.smooth(duration: 0.32)` curve (`cubic-bezier(0.22, 1, 0.36, 1)`). */
    val SmoothEasing: Easing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)

    /** Short non-spatial transition. Collapses to an instant change under reduced motion. */
    fun <T> short(reduceMotion: Boolean = false): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else tween(ShortDurationMillis, easing = StandardEasing)

    /** Long non-spatial transition. Collapses to an instant change under reduced motion. */
    fun <T> long(reduceMotion: Boolean = false): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else tween(LongDurationMillis, easing = EmphasizedEasing)

    /** iOS-matched smooth transition (`320ms`). Collapses to an instant change under reduced motion. */
    fun <T> smooth(reduceMotion: Boolean = false): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else tween(SmoothDurationMillis, easing = SmoothEasing)

    /** iOS-matched modal presentation transition (`340ms`). Collapses to instant under reduced motion. */
    fun <T> modal(reduceMotion: Boolean = false): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else tween(ModalDurationMillis, easing = SmoothEasing)

    /** iOS-matched tab crossfade (`160ms`). Collapses to instant under reduced motion. */
    fun <T> tabCrossfade(reduceMotion: Boolean = false): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else tween(TabCrossfadeDurationMillis, easing = StandardEasing)

    /** Spring for dialog and popover arrivals (`dampingRatio = 0.86f, stiffness = 450f`). */
    fun <T> modalEnterSpring(): SpringSpec<T> = spring(
        dampingRatio = 0.86f,
        stiffness = 450f
    )

    /** Reduced motion when the user opts in inside Aiden or turns system animations off. */
    fun isReducedMotion(appPreference: Boolean, systemAnimatorScale: Float): Boolean =
        appPreference || systemAnimatorScale == 0f

    fun <T> spatialExpressiveSpring(): SpringSpec<T> = spring(
        dampingRatio = 0.8f,
        stiffness = 380f
    )

    fun <T> bouncySpring(): SpringSpec<T> = spring(
        dampingRatio = Spring.DampingRatioLowBouncy,
        stiffness = Spring.StiffnessMediumLow
    )

    fun <T> snappySpring(): SpringSpec<T> = spring(
        dampingRatio = Spring.DampingRatioNoBouncy,
        stiffness = Spring.StiffnessMedium
    )

    /** Spring for movement, size, and shape changes; instant when motion is reduced. */
    fun <T> spatial(reduceMotion: Boolean): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else spatialExpressiveSpring()

    /** Color and opacity changes: the Untitled [short] step; instant when motion is reduced. */
    fun <T> nonSpatial(reduceMotion: Boolean): FiniteAnimationSpec<T> = short(reduceMotion)

    /** Critically damped spring for small indicators; instant when motion is reduced. */
    fun <T> snappy(reduceMotion: Boolean): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else snappySpring()

    /** Playful overshoot spring for hero moments; instant when motion is reduced. */
    fun <T> bouncy(reduceMotion: Boolean): FiniteAnimationSpec<T> =
        if (reduceMotion) snap() else bouncySpring()

    /** Scale a pressed surface settles at; 1f (no compression) when motion is reduced. */
    fun pressedScale(pressed: Boolean, reduceMotion: Boolean, targetScale: Float = 0.96f): Float =
        if (pressed && !reduceMotion) targetScale else 1f
}

/**
 * True when the user turned on Appearance → Reduce motion, or when the system animator
 * duration scale is off. Every spring, morph, infinite transition, and press compression
 * must hold still when this is true.
 */
@Composable
fun aidenReduceMotion(): Boolean {
    val configReduce = AidenTheme.config.reduceMotion
    val context = LocalContext.current
    val systemScale = remember(context) {
        runCatching {
            Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }.getOrDefault(1f)
    }
    return AidenMotion.isReducedMotion(configReduce, systemScale)
}

/**
 * Adds a subtle, tactile scale compression on pointer down (0.96x).
 *
 * Pass [onClick] only when this modifier is the element's sole click handler; it then
 * also exposes button semantics. When the element already uses `clickable`, a `Button`,
 * or an `IconButton`, prefer the [InteractionSource] overload so a tap fires once.
 */
fun Modifier.tactilePress(
    targetScale: Float = 0.96f,
    onClick: (() -> Unit)? = null
): Modifier = composed {
    val reduceMotion = aidenReduceMotion()
    var isPressed by remember { mutableStateOf(false) }
    val currentOnClick by rememberUpdatedState(onClick)
    val scale by animateFloatAsState(
        targetValue = AidenMotion.pressedScale(isPressed, reduceMotion, targetScale),
        animationSpec = if (reduceMotion) snap() else spring(dampingRatio = 0.7f, stiffness = 500f),
        label = "tactile_scale"
    )

    val clickSemantics = if (onClick != null) {
        Modifier.semantics {
            role = Role.Button
            onClick { currentOnClick?.invoke(); true }
        }
    } else {
        Modifier
    }

    this
        .graphicsLayer {
            scaleX = scale
            scaleY = scale
        }
        .then(clickSemantics)
        .pointerInput(Unit) {
            awaitEachGesture {
                awaitFirstDown().also { isPressed = true }
                val up = waitForUpOrCancellation()
                isPressed = false
                if (up != null) currentOnClick?.invoke()
            }
        }
}

/**
 * Press compression driven by an existing [InteractionSource], so it pairs with
 * `clickable`, `Button`, or `Surface(onClick)` without registering a second tap handler.
 */
fun Modifier.tactilePress(
    interactionSource: InteractionSource,
    targetScale: Float = 0.96f
): Modifier = composed {
    val reduceMotion = aidenReduceMotion()
    val pressed by interactionSource.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = AidenMotion.pressedScale(pressed, reduceMotion, targetScale),
        animationSpec = if (reduceMotion) snap() else spring(dampingRatio = 0.7f, stiffness = 500f),
        label = "tactile_scale"
    )
    graphicsLayer {
        scaleX = scale
        scaleY = scale
    }
}

/**
 * Exponential vertical scrim with natural curve decay (prevents banding on glass headers/footers).
 */
fun Modifier.exponentialVerticalScrim(
    color: Color,
    startYPercentage: Float = 0f,
    endYPercentage: Float = 1f,
    decay: Float = 1.8f,
    numStops: Int = 16
): Modifier = this.drawWithCache {
    val brush = Brush.verticalGradient(
        colors = exponentialScrimColors(color, decay, numStops, startYPercentage < endYPercentage)
    )
    onDrawWithContent {
        drawContent()
        val top = size.height * minOf(startYPercentage, endYPercentage)
        val height = size.height * kotlin.math.abs(endYPercentage - startYPercentage)
        drawRect(brush = brush, topLeft = Offset(0f, top), size = Size(size.width, height))
    }
}

/**
 * Gradient stops for [exponentialVerticalScrim]: transparent at the leading edge and
 * reaching [color] at the trailing edge along an `x^decay` curve.
 */
fun exponentialScrimColors(
    color: Color,
    decay: Float = 1.8f,
    numStops: Int = 16,
    ascending: Boolean = true
): List<Color> {
    val colors = List(numStops) { i ->
        val x = i.toFloat() / (numStops - 1)
        color.copy(alpha = color.alpha * x.pow(decay))
    }
    return if (ascending) colors else colors.reversed()
}

/**
 * Triggers a smooth exit animation on the enclosing [AidenAnimatedDialog],
 * [AidenAnimatedFullScreenModal], or [AidenAnimatedPopover] before invoking its
 * `onDismissRequest`. Content inside animated modals should invoke this for explicit
 * close/done/cancel buttons so dismissals animate out smoothly rather than cutting.
 */
val LocalAidenModalDismiss = compositionLocalOf<(() -> Unit)?> { null }

/**
 * True while the enclosing [AidenAnimatedDialog], [AidenAnimatedFullScreenModal], or
 * [AidenAnimatedPopover] is running its exit transition. Content inside animated modals
 * can read this to guard non-pointer triggers such as IME actions against firing mid-exit.
 */
val LocalAidenModalIsDismissing = compositionLocalOf { false }

/** Reusable animated modal scrim with reduce-motion support and optional tap-to-dismiss. */
@Composable
fun AidenModalScrim(
    visible: Boolean,
    onClick: (() -> Unit)?,
    modifier: Modifier = Modifier,
    color: Color = Color.Black.copy(alpha = 0.42f)
) {
    val reduceMotion = aidenReduceMotion()
    val alpha by animateFloatAsState(
        targetValue = if (visible) 1f else 0f,
        animationSpec = if (reduceMotion) snap() else tween(AidenMotion.ShortDurationMillis, easing = AidenMotion.StandardEasing),
        label = "aiden_modal_scrim"
    )
    if (visible || alpha > 0.001f) {
        val tapModifier = if (onClick != null) {
            Modifier.clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick
            )
        } else {
            Modifier
        }
        Box(
            modifier = modifier
                .fillMaxSize()
                .graphicsLayer { this.alpha = alpha }
                .background(color)
                .then(tapModifier)
        )
    }
}

private suspend fun awaitModalDismissRecoveryFrame() {
    val frameClock = coroutineContext[MonotonicFrameClock]
    if (frameClock != null) {
        // Wait two frames so a host state update inside onDismissRequest() has a full
        // recomposition/disposal pass to unmount the Dialog and cancel this scope.
        frameClock.withFrameNanos {}
        frameClock.withFrameNanos {}
    } else {
        yield()
    }
}

internal class AidenAnimatedModalController(
    initialVisible: Boolean,
    private val scope: CoroutineScope,
    private val exitDurationMillis: () -> Long,
    private val onDismissRequest: () -> Unit,
    private val awaitDismissRecovery: suspend () -> Unit = { awaitModalDismissRecoveryFrame() }
) {
    val visibleState = MutableTransitionState(initialVisible)
    var isDismissing by mutableStateOf(false)
        private set

    fun enter() {
        if (!isDismissing) {
            visibleState.targetState = true
        }
    }

    fun requestDismiss() {
        if (isDismissing) return
        isDismissing = true
        val exitMs = exitDurationMillis()
        visibleState.targetState = false
        if (exitMs <= 0L) {
            onDismissRequest()
            scope.launch {
                awaitDismissRecovery()
                if (isActive && isDismissing) {
                    isDismissing = false
                    visibleState.targetState = true
                }
            }
            return
        }
        scope.launch {
            withTimeoutOrNull(exitMs + 120L) {
                snapshotFlow { visibleState.isIdle && !visibleState.currentState }
                    .first { it }
            }
            onDismissRequest()
            awaitDismissRecovery()
            if (isActive && isDismissing) {
                isDismissing = false
                visibleState.targetState = true
            }
        }
    }
}

@Composable
private fun AidenClearDialogWindowChrome() {
    val view = LocalView.current
    SideEffect {
        val window = (view.parent as? DialogWindowProvider)?.window ?: return@SideEffect
        window.setDimAmount(0f)
        window.setWindowAnimations(0)
    }
}

/** Prevents taps on empty modal surface area from falling through to the dismiss scrim behind it. */
private fun Modifier.consumeModalSurfaceTaps(): Modifier = pointerInput(Unit) {
    awaitEachGesture {
        awaitFirstDown(requireUnconsumed = false)
        waitForUpOrCancellation()?.consume()
    }
}

/** Consumes all pointer and key input on modal content while it is animating out. */
private fun Modifier.blockInputWhileDismissing(isDismissing: Boolean): Modifier =
    if (!isDismissing) {
        this
    } else {
        this
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                    }
                }
            }
            .onPreviewKeyEvent { true }
    }

/**
 * Animated modal dialog with smooth scrim fade, subtle scale (`0.94f -> 1f`), and `12.dp`
 * vertical rise (`spring(0.86f, 450f)`). Plays its exit animation before invoking
 * [onDismissRequest] on back press, scrim tap, or [LocalAidenModalDismiss]. Collapses to
 * instant visibility under [aidenReduceMotion].
 */
@Composable
fun AidenAnimatedDialog(
    onDismissRequest: () -> Unit,
    properties: DialogProperties = DialogProperties(),
    content: @Composable () -> Unit
) {
    val reduceMotion = aidenReduceMotion()
    val currentReduceMotion by rememberUpdatedState(reduceMotion)
    val currentOnDismiss by rememberUpdatedState(onDismissRequest)
    val scope = rememberCoroutineScope()
    val controller = remember(scope) {
        AidenAnimatedModalController(
            initialVisible = currentReduceMotion,
            scope = scope,
            exitDurationMillis = { if (currentReduceMotion) 0L else 180L },
            onDismissRequest = { currentOnDismiss() }
        )
    }
    LaunchedEffect(controller) {
        controller.enter()
    }
    val risePx = with(LocalDensity.current) { 12.dp.roundToPx() }
    val hostProperties = DialogProperties(
        dismissOnBackPress = properties.dismissOnBackPress,
        dismissOnClickOutside = false,
        securePolicy = properties.securePolicy,
        usePlatformDefaultWidth = false,
        decorFitsSystemWindows = false
    )

    Dialog(
        onDismissRequest = {
            if (properties.dismissOnBackPress) controller.requestDismiss()
        },
        properties = hostProperties
    ) {
        AidenClearDialogWindowChrome()
        CompositionLocalProvider(
            LocalAidenModalDismiss provides controller::requestDismiss,
            LocalAidenModalIsDismissing provides controller.isDismissing
        ) {
            Box(modifier = Modifier.fillMaxSize()) {
                AidenModalScrim(
                    visible = controller.visibleState.targetState,
                    onClick = if (properties.dismissOnClickOutside) controller::requestDismiss else null
                )
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .safeDrawingPadding(),
                    contentAlignment = Alignment.Center
                ) {
                    AnimatedVisibility(
                        visibleState = controller.visibleState,
                        enter = if (reduceMotion) {
                            EnterTransition.None
                        } else {
                            fadeIn(tween(AidenMotion.TabCrossfadeDurationMillis, easing = AidenMotion.StandardEasing)) +
                                scaleIn(
                                    initialScale = 0.94f,
                                    animationSpec = AidenMotion.modalEnterSpring()
                                ) +
                                slideInVertically(
                                    animationSpec = AidenMotion.modalEnterSpring(),
                                    initialOffsetY = { risePx }
                                )
                        },
                        exit = if (reduceMotion) {
                            ExitTransition.None
                        } else {
                            fadeOut(tween(AidenMotion.TabCrossfadeDurationMillis, easing = AidenMotion.StandardEasing)) +
                                scaleOut(
                                    targetScale = 0.96f,
                                    animationSpec = tween(180, easing = AidenMotion.StandardEasing)
                                ) +
                                slideOutVertically(
                                    animationSpec = tween(180, easing = AidenMotion.StandardEasing),
                                    targetOffsetY = { risePx }
                                )
                        }
                    ) {
                        val containerModifier = if (properties.usePlatformDefaultWidth) {
                            Modifier
                                .padding(horizontal = 24.dp)
                                .widthIn(min = 280.dp, max = 560.dp)
                        } else {
                            Modifier
                        }
                        Box(
                            modifier = containerModifier
                                .blockInputWhileDismissing(controller.isDismissing)
                                .consumeModalSurfaceTaps()
                        ) {
                            content()
                        }
                    }
                }
            }
        }
    }
}

/**
 * Full-screen modal cover rising smoothly from the bottom (`slideInVertically { it } + fadeIn(120ms)`),
 * with a matching slide-down exit on dismiss. Collapses to instant visibility under
 * [aidenReduceMotion].
 */
@Composable
fun AidenAnimatedFullScreenModal(
    onDismissRequest: () -> Unit,
    properties: DialogProperties = DialogProperties(
        usePlatformDefaultWidth = false,
        decorFitsSystemWindows = false
    ),
    content: @Composable () -> Unit
) {
    val reduceMotion = aidenReduceMotion()
    val currentReduceMotion by rememberUpdatedState(reduceMotion)
    val currentOnDismiss by rememberUpdatedState(onDismissRequest)
    val scope = rememberCoroutineScope()
    val controller = remember(scope) {
        AidenAnimatedModalController(
            initialVisible = currentReduceMotion,
            scope = scope,
            exitDurationMillis = {
                if (currentReduceMotion) 0L else AidenMotion.ModalDurationMillis.toLong()
            },
            onDismissRequest = { currentOnDismiss() }
        )
    }
    LaunchedEffect(controller) {
        controller.enter()
    }
    val hostProperties = DialogProperties(
        dismissOnBackPress = properties.dismissOnBackPress,
        dismissOnClickOutside = false,
        securePolicy = properties.securePolicy,
        usePlatformDefaultWidth = false,
        decorFitsSystemWindows = properties.decorFitsSystemWindows
    )

    Dialog(
        onDismissRequest = {
            if (properties.dismissOnBackPress) controller.requestDismiss()
        },
        properties = hostProperties
    ) {
        AidenClearDialogWindowChrome()
        CompositionLocalProvider(
            LocalAidenModalDismiss provides controller::requestDismiss,
            LocalAidenModalIsDismissing provides controller.isDismissing
        ) {
            Box(modifier = Modifier.fillMaxSize()) {
                AidenModalScrim(
                    visible = controller.visibleState.targetState,
                    onClick = if (properties.dismissOnClickOutside) controller::requestDismiss else null,
                    color = Color.Black.copy(alpha = 0.28f)
                )
                AnimatedVisibility(
                    visibleState = controller.visibleState,
                    modifier = Modifier.fillMaxSize(),
                    enter = if (reduceMotion) {
                        EnterTransition.None
                    } else {
                        slideInVertically(
                            animationSpec = tween(AidenMotion.ModalDurationMillis, easing = AidenMotion.SmoothEasing),
                            initialOffsetY = { it }
                        ) + fadeIn(tween(120, easing = AidenMotion.StandardEasing))
                    },
                    exit = if (reduceMotion) {
                        ExitTransition.None
                    } else {
                        slideOutVertically(
                            animationSpec = tween(AidenMotion.ModalDurationMillis, easing = AidenMotion.SmoothEasing),
                            targetOffsetY = { it }
                        ) + fadeOut(tween(180, easing = AidenMotion.StandardEasing))
                    }
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .blockInputWhileDismissing(controller.isDismissing)
                            .consumeModalSurfaceTaps()
                    ) {
                        content()
                    }
                }
            }
        }
    }
}

/**
 * Animated popover modal with a fading scrim, spring scale (`0.92f -> 1f` from [transformOrigin]),
 * `16.dp` vertical rise, and smooth exit before invoking [onDismissRequest]. Collapses to
 * instant visibility under [aidenReduceMotion].
 */
@Composable
fun AidenAnimatedPopover(
    onDismissRequest: () -> Unit,
    alignment: Alignment = Alignment.BottomCenter,
    transformOrigin: TransformOrigin = TransformOrigin(0.5f, 1f),
    properties: DialogProperties = DialogProperties(usePlatformDefaultWidth = false),
    content: @Composable () -> Unit
) {
    val reduceMotion = aidenReduceMotion()
    val currentReduceMotion by rememberUpdatedState(reduceMotion)
    val currentOnDismiss by rememberUpdatedState(onDismissRequest)
    val scope = rememberCoroutineScope()
    val controller = remember(scope) {
        AidenAnimatedModalController(
            initialVisible = currentReduceMotion,
            scope = scope,
            exitDurationMillis = {
                if (currentReduceMotion) 0L else 180L
            },
            onDismissRequest = { currentOnDismiss() }
        )
    }
    LaunchedEffect(controller) {
        controller.enter()
    }
    val risePx = with(LocalDensity.current) { 16.dp.roundToPx() }
    val hostProperties = DialogProperties(
        dismissOnBackPress = properties.dismissOnBackPress,
        dismissOnClickOutside = false,
        securePolicy = properties.securePolicy,
        usePlatformDefaultWidth = false,
        decorFitsSystemWindows = false
    )

    Dialog(
        onDismissRequest = {
            if (properties.dismissOnBackPress) controller.requestDismiss()
        },
        properties = hostProperties
    ) {
        AidenClearDialogWindowChrome()
        CompositionLocalProvider(
            LocalAidenModalDismiss provides controller::requestDismiss,
            LocalAidenModalIsDismissing provides controller.isDismissing
        ) {
            Box(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = alignment
            ) {
                AidenModalScrim(
                    visible = controller.visibleState.targetState,
                    onClick = if (properties.dismissOnClickOutside) controller::requestDismiss else null,
                    color = Color.Black.copy(alpha = 0.28f)
                )
                AnimatedVisibility(
                    visibleState = controller.visibleState,
                    enter = if (reduceMotion) {
                        EnterTransition.None
                    } else {
                        fadeIn(tween(140, easing = AidenMotion.StandardEasing)) +
                            scaleIn(
                                initialScale = 0.92f,
                                transformOrigin = transformOrigin,
                                animationSpec = AidenMotion.modalEnterSpring()
                            ) +
                            slideInVertically(
                                animationSpec = AidenMotion.modalEnterSpring(),
                                initialOffsetY = { risePx }
                            )
                    },
                    exit = if (reduceMotion) {
                        ExitTransition.None
                    } else {
                        fadeOut(tween(AidenMotion.TabCrossfadeDurationMillis, easing = AidenMotion.StandardEasing)) +
                            scaleOut(
                                targetScale = 0.94f,
                                transformOrigin = transformOrigin,
                                animationSpec = tween(180, easing = AidenMotion.StandardEasing)
                            ) +
                            slideOutVertically(
                                animationSpec = tween(180, easing = AidenMotion.StandardEasing),
                                targetOffsetY = { risePx }
                            )
                    }
                ) {
                    Box(
                        modifier = Modifier
                            .blockInputWhileDismissing(controller.isDismissing)
                            .consumeModalSurfaceTaps()
                    ) {
                        content()
                    }
                }
            }
        }
    }
}
