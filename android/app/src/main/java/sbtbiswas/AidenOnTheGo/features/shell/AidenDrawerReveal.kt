package sbtbiswas.AidenOnTheGo.features.shell

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import kotlin.math.abs
import kotlin.math.round

/**
 * Pure geometry and settle physics for the push-aside sidebar drawer, matching
 * iOS `AidenDrawerGeometry` (`ios/AidenOnTheGo/Models/AidenDrawerModel.swift`) 1:1.
 *
 * At compact width, the drawer lies beneath the main screen at the leading edge
 * and the main screen slides toward the trailing edge, leaving a tappable slice.
 * At expanded width or under Reduce Motion, the drawer overlays the content.
 */
object AidenDrawerGeometry {
    /** Concept 03: a 330pt column on a 402pt screen. */
    const val CONCEPT_RATIO: Float = 330f / 402f

    /** Wider than this and the column becomes mostly empty space (landscape / tablet). */
    const val MAX_WIDTH_DP: Float = 360f

    /** Minimum visible slice of the pushed screen so the user can see and tap it closed. */
    const val MIN_SLICE_DP: Float = 56f

    /** Fraction of its own width the drawer trails behind by when shut (-25% parallax). */
    const val PARALLAX: Float = 0.25f

    /** Velocity in dp/s past which a release is treated as an intentional flick. */
    const val FLICK_VELOCITY: Float = 600f

    /** Projection horizon in seconds for deciding where a slow release settles. */
    const val COAST_TIME: Float = 0.15f

    /** Leading-edge touch band width in dp for pulling the drawer open interactively. */
    const val EDGE_BAND_DP: Float = 24f

    /** Maximum vertical span (dp) reserved for leading-edge system gesture exclusion (< 200dp limit). */
    const val MAX_SYSTEM_GESTURE_EXCLUSION_HEIGHT_DP: Float = 196f

    /** Progress threshold below which the drawer is treated as completely shut. */
    const val REVEAL_THRESHOLD: Float = 0.001f

    /** Maximum corner radius (dp) applied to the pushed screen card when fully open. */
    const val PUSHED_CARD_CORNER_DP: Float = 28f

    /** Maximum elevation shadow (dp) cast by the pushed screen card when fully open. */
    const val PUSHED_CARD_ELEVATION_DP: Float = 12f

    /**
     * The drawer column width in whole dp for a container [containerWidthDp] wide.
     * Any [leadingInsetDp] (e.g. landscape display cutout on the leading side) is
     * excluded from the column width so nothing draws beneath it.
     */
    fun width(containerWidthDp: Float, leadingInsetDp: Float = 0f): Float {
        val usable = containerWidthDp - leadingInsetDp.coerceAtLeast(0f)
        if (usable <= 0f) return 0f
        val proportional = round(usable * CONCEPT_RATIO)
        return maxOf(0f, minOf(proportional, MAX_WIDTH_DP, usable - MIN_SLICE_DP))
    }

    /**
     * Total horizontal travel in dp needed for the pushed screen to expose the
     * full drawer column plus any [leadingInsetDp] before it.
     */
    fun travel(containerWidthDp: Float, leadingInsetDp: Float = 0f): Float {
        val column = width(containerWidthDp, leadingInsetDp)
        return if (column > 0f) column + leadingInsetDp.coerceAtLeast(0f) else 0f
    }

    /**
     * Clamped reveal progress in `[0f, 1f]` after dragging [translationPx] from [start].
     * In RTL layouts the drawer sits on the right, so opening is a drag to the left.
     */
    fun progress(
        start: Float,
        translationPx: Float,
        travelPx: Float,
        isRtl: Boolean = false
    ): Float {
        if (travelPx <= 0f) return if (start > 0.5f) 1f else 0f
        val towardTrailing = if (isRtl) -translationPx else translationPx
        return (start + towardTrailing / travelPx).coerceIn(0f, 1f)
    }

    /**
     * Whether a drag released at [progress] moving at [velocityPxPerSec] settles open.
     * A fast flick (>= [FLICK_VELOCITY] dp/s) decides by direction; a slow release
     * projects [COAST_TIME] seconds ahead and crosses the 0.5 midpoint.
     */
    fun settlesOpen(
        progress: Float,
        velocityPxPerSec: Float,
        travelPx: Float,
        isRtl: Boolean = false,
        density: Float = 1f
    ): Boolean {
        val towardTrailing = if (isRtl) -velocityPxPerSec else velocityPxPerSec
        val flickThresholdPx = FLICK_VELOCITY * density.coerceAtLeast(0.01f)
        if (abs(towardTrailing) >= flickThresholdPx) return towardTrailing > 0f
        if (travelPx <= 0f) return progress >= 0.5f
        val coasted = progress + towardTrailing * COAST_TIME / travelPx
        return coasted >= 0.5f
    }

    /**
     * Physical `translationX` in pixels for the pushed main screen.
     * Reduce Motion keeps the main screen stationary (`0f`).
     */
    fun contentOffsetPx(
        progress: Float,
        travelPx: Float,
        reduceMotion: Boolean,
        isRtl: Boolean = false
    ): Float {
        if (reduceMotion) return 0f
        val clamped = progress.coerceIn(0f, 1f)
        val magnitude = travelPx * clamped
        return if (isRtl) -magnitude else magnitude
    }

    /**
     * Physical `translationX` in pixels for the drawer sitting beneath the pushed screen:
     * starts tucked [PARALLAX] (25%) behind the leading edge and catches up to `0f` at `1f`.
     */
    fun drawerOffsetPx(
        progress: Float,
        widthPx: Float,
        reduceMotion: Boolean,
        isRtl: Boolean = false
    ): Float {
        if (reduceMotion) return 0f
        val clamped = progress.coerceIn(0f, 1f)
        val lag = (1f - clamped) * widthPx * PARALLAX
        return if (isRtl) lag else -lag
    }

    /**
     * Physical `translationX` in pixels for the drawer in overlay mode (expanded/tablet):
     * slides in completely from the leading edge, or stays at `0f` to fade in place under
     * Reduce Motion.
     */
    fun overlayDrawerOffsetPx(
        progress: Float,
        widthPx: Float,
        reduceMotion: Boolean,
        isRtl: Boolean = false
    ): Float {
        if (reduceMotion) return 0f
        val clamped = progress.coerceIn(0f, 1f)
        val hidden = (1f - clamped) * widthPx
        return if (isRtl) hidden else -hidden
    }

    /**
     * Vertically centered leading-edge rectangle (in local container pixels) for Android's
     * system gesture exclusion, bounded to [maxHeightPx] (196dp, strictly within Android's 200dp
     * per-edge cap) and mirrored to the physical right edge in RTL.
     */
    fun leadingEdgeExclusionRect(
        boundsWidthPx: Float,
        boundsHeightPx: Float,
        edgeBandPx: Float,
        maxHeightPx: Float,
        isRtl: Boolean = false
    ): Rect {
        if (boundsWidthPx <= 0f || boundsHeightPx <= 0f || edgeBandPx <= 0f || maxHeightPx <= 0f) {
            return Rect.Zero
        }
        val width = minOf(edgeBandPx, boundsWidthPx)
        val height = minOf(boundsHeightPx, maxHeightPx)
        val top = (boundsHeightPx - height) * 0.5f
        val left = if (isRtl) boundsWidthPx - width else 0f
        return Rect(
            left = left,
            top = top,
            right = left + width,
            bottom = top + height
        )
    }
}

/**
 * Animatable reveal state for [AidenPushDrawerContainer].
 *
 * `progress` runs from `0f` (closed) to `1f` (open). Read `progress.value` inside
 * draw-phase modifiers (`graphicsLayer`, `drawWithContent`) so drags run at display
 * refresh rate with zero recomposition per frame.
 */
@Stable
class AidenPushDrawerState(initialOpen: Boolean = false) {
    val progress: Animatable<Float, AnimationVector1D> = Animatable(if (initialOpen) 1f else 0f)

    /** True when the drawer is open or past the midpoint; backed by [derivedStateOf]. */
    val isOpen: Boolean by derivedStateOf { progress.value >= 0.5f }

    /** True whenever any portion of the drawer is visible on screen; backed by [derivedStateOf]. */
    val isRevealed: Boolean by derivedStateOf { progress.value > AidenDrawerGeometry.REVEAL_THRESHOLD }

    suspend fun open(reduceMotion: Boolean = false) {
        progress.animateTo(
            targetValue = 1f,
            animationSpec = settleAnimationSpec(reduceMotion)
        )
    }

    suspend fun close(reduceMotion: Boolean = false) {
        progress.animateTo(
            targetValue = 0f,
            animationSpec = settleAnimationSpec(reduceMotion)
        )
    }

    suspend fun snapTo(target: Float) {
        progress.snapTo(target.coerceIn(0f, 1f))
    }

    companion object {
        const val OPEN_CLOSE_DURATION_MILLIS: Int = 320
        const val REDUCE_MOTION_DURATION_MILLIS: Int = 200
        val SmoothEasing = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)

        fun settleAnimationSpec(reduceMotion: Boolean): AnimationSpec<Float> =
            if (reduceMotion) {
                tween(durationMillis = REDUCE_MOTION_DURATION_MILLIS, easing = FastOutSlowInEasing)
            } else {
                tween(durationMillis = OPEN_CLOSE_DURATION_MILLIS, easing = SmoothEasing)
            }

        val Saver: Saver<AidenPushDrawerState, Boolean> = Saver(
            save = { it.isOpen },
            restore = { AidenPushDrawerState(initialOpen = it) }
        )
    }
}

/** Remembers an [AidenPushDrawerState] across recompositions and configuration changes. */
@Composable
fun rememberAidenPushDrawerState(initialOpen: Boolean = false): AidenPushDrawerState =
    rememberSaveable(saver = AidenPushDrawerState.Saver) {
        AidenPushDrawerState(initialOpen = initialOpen)
    }

/**
 * iOS-parity sidebar container supporting both compact push-aside mode and expanded/Reduce Motion
 * overlay mode.
 *
 * - **Compact push-aside (`pushesContent && !reduceMotion`):** The drawer sits underneath the main
 *   screen with `-25%` parallax lag. As it opens, the main screen slides smoothly aside in the
 *   draw phase (`graphicsLayer`), rounds its corners (`0dp -> 28dp`), and gains a crisp hairline
 *   border and soft elevation shadow. Tapping the pushed slice, dragging horizontally, or pressing
 *   Back closes it; swiping from the leading `24dp` edge band opens it interactively.
 * - **Overlay (`!pushesContent || reduceMotion`):** The main screen stays stationary behind an
 *   animated scrim while the drawer slides in from the leading edge (or fades in place under
 *   Reduce Motion).
 *
 * The drawer slot is only composed when `progress > 0.001f`, keeping closed cost and TalkBack
 * reach at zero.
 */
@Composable
fun AidenPushDrawerContainer(
    state: AidenPushDrawerState,
    pushesContent: Boolean,
    modifier: Modifier = Modifier,
    gesturesEnabled: Boolean = true,
    onOpenStart: (() -> Unit)? = null,
    drawerContent: @Composable () -> Unit,
    content: @Composable () -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val density = LocalDensity.current
    val isRtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val scope = rememberCoroutineScope()

    val slidesAside = pushesContent && !reduceMotion
    val isRevealed = state.isRevealed

    val currentOnOpenStart by rememberUpdatedState(onOpenStart)
    val currentReduceMotion by rememberUpdatedState(reduceMotion)
    val currentGesturesEnabled by rememberUpdatedState(gesturesEnabled)

    var wasRevealed by remember { mutableStateOf(state.isRevealed) }
    LaunchedEffect(isRevealed) {
        if (isRevealed && !wasRevealed) {
            currentOnOpenStart?.invoke()
        }
        wasRevealed = isRevealed
    }

    var measuredWidthPx by remember { mutableIntStateOf(0) }
    val fallbackWidthPx = LocalWindowInfo.current.containerSize.width
    val effectiveWidthPx = if (measuredWidthPx > 0) measuredWidthPx else fallbackWidthPx
    val containerWidthDp = with(density) { effectiveWidthPx.toDp().value }
    val drawerWidthDp = AidenDrawerGeometry.width(containerWidthDp).dp
    val drawerWidthPx = with(density) { drawerWidthDp.toPx() }
    val travelPx = drawerWidthPx
    val edgeBandPx = with(density) { AidenDrawerGeometry.EDGE_BAND_DP.dp.toPx() }
    val maxExclusionHeightPx = with(density) {
        AidenDrawerGeometry.MAX_SYSTEM_GESTURE_EXCLUSION_HEIGHT_DP.dp.toPx()
    }

    val closeDescription = stringResource(R.string.drawer_close_cd)
    val drawerPaneTitle = stringResource(R.string.shell_v3_open_menu)
    val hairlineColor = palette.foreground
    val scrimColor = palette.scrim

    Box(
        modifier = modifier
            .fillMaxSize()
            .onSizeChanged { measuredWidthPx = it.width }
            .then(
                if (gesturesEnabled && !isRevealed) {
                    Modifier.systemGestureExclusion { coordinates ->
                        AidenDrawerGeometry.leadingEdgeExclusionRect(
                            boundsWidthPx = coordinates.size.width.toFloat(),
                            boundsHeightPx = coordinates.size.height.toFloat(),
                            edgeBandPx = edgeBandPx,
                            maxHeightPx = maxExclusionHeightPx,
                            isRtl = isRtl
                        )
                    }
                } else {
                    Modifier
                }
            )
            .background(if (slidesAside && isRevealed) palette.sidebar else Color.Transparent)
            .pointerInput(state, isRtl, travelPx, edgeBandPx) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    if (!currentGesturesEnabled || travelPx <= 0f) return@awaitEachGesture

                    val startProgress = state.progress.value.coerceIn(0f, 1f)
                    val drawerActive = startProgress > AidenDrawerGeometry.REVEAL_THRESHOLD
                    if (!drawerActive) {
                        val inEdgeBand = if (isRtl) {
                            down.position.x >= size.width - edgeBandPx
                        } else {
                            down.position.x <= edgeBandPx
                        }
                        if (!inEdgeBand) return@awaitEachGesture
                    }

                    var totalDrag = 0f
                    val dragStart = awaitHorizontalTouchSlopOrCancellation(down.id) { change, over ->
                        val towardTrailing = if (isRtl) -over else over
                        if (drawerActive || towardTrailing > 0f) {
                            change.consume()
                            totalDrag = over
                        }
                    }
                    if (dragStart == null || !dragStart.isConsumed) return@awaitEachGesture

                    var dragStarted = false
                    var settled = false
                    try {
                        dragStarted = true
                        val velocityTracker = VelocityTracker()
                        velocityTracker.addPosition(dragStart.uptimeMillis, dragStart.position)
                        val initialProgress = AidenDrawerGeometry.progress(
                            start = startProgress,
                            translationPx = totalDrag,
                            travelPx = travelPx,
                            isRtl = isRtl
                        )
                        scope.launch(start = CoroutineStart.UNDISPATCHED) {
                            state.snapTo(initialProgress)
                        }

                        horizontalDrag(dragStart.id) { change ->
                            val dx = change.positionChange().x
                            if (dx != 0f) {
                                change.consume()
                                totalDrag += dx
                                velocityTracker.addPosition(change.uptimeMillis, change.position)
                                val updated = AidenDrawerGeometry.progress(
                                    start = startProgress,
                                    translationPx = totalDrag,
                                    travelPx = travelPx,
                                    isRtl = isRtl
                                )
                                scope.launch(start = CoroutineStart.UNDISPATCHED) {
                                    state.snapTo(updated)
                                }
                            }
                        }

                        val velocityPxPerSec = velocityTracker.calculateVelocity().x
                        val shouldOpen = AidenDrawerGeometry.settlesOpen(
                            progress = state.progress.value,
                            velocityPxPerSec = velocityPxPerSec,
                            travelPx = travelPx,
                            isRtl = isRtl,
                            density = density.density
                        )
                        settled = true
                        scope.launch {
                            if (shouldOpen) {
                                state.open(currentReduceMotion)
                            } else {
                                state.close(currentReduceMotion)
                            }
                        }
                    } finally {
                        if (dragStarted && !settled) {
                            scope.launch {
                                if (state.progress.value >= 0.5f) {
                                    state.open(currentReduceMotion)
                                } else {
                                    state.close(currentReduceMotion)
                                }
                            }
                        }
                    }
                }
            }
    ) {
        // Main app content stays at one stable slot in the composition tree; zIndex flips
        // cleanly between push-aside (on top of drawer) and overlay (under scrim + drawer).
        Box(
            modifier = Modifier
                .fillMaxSize()
                .zIndex(if (slidesAside) 2f else 0f)
                .graphicsLayer {
                    if (slidesAside) {
                        val p = state.progress.value.coerceIn(0f, 1f)
                        translationX = AidenDrawerGeometry.contentOffsetPx(
                            progress = p,
                            travelPx = travelPx,
                            reduceMotion = false,
                            isRtl = isRtl
                        )
                        if (p > AidenDrawerGeometry.REVEAL_THRESHOLD) {
                            val cornerPx = AidenDrawerGeometry.PUSHED_CARD_CORNER_DP.dp.toPx() * p
                            shape = RoundedCornerShape(cornerPx)
                            clip = true
                            shadowElevation = AidenDrawerGeometry.PUSHED_CARD_ELEVATION_DP.dp.toPx() * p
                        } else {
                            shape = RectangleShape
                            clip = false
                            shadowElevation = 0f
                        }
                    } else {
                        translationX = 0f
                        shape = RectangleShape
                        clip = false
                        shadowElevation = 0f
                    }
                }
                .drawWithContent {
                    drawContent()
                    if (slidesAside) {
                        val p = state.progress.value.coerceIn(0f, 1f)
                        if (p > AidenDrawerGeometry.REVEAL_THRESHOLD) {
                            val strokePx = 1.dp.toPx()
                            val inset = strokePx / 2f
                            val cornerPx = AidenDrawerGeometry.PUSHED_CARD_CORNER_DP.dp.toPx() * p
                            drawRoundRect(
                                color = hairlineColor.copy(alpha = 0.10f * p),
                                topLeft = Offset(inset, inset),
                                size = Size(size.width - strokePx, size.height - strokePx),
                                cornerRadius = CornerRadius(cornerPx, cornerPx),
                                style = Stroke(width = strokePx)
                            )
                        }
                    }
                }
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .then(
                        if (isRevealed) {
                            Modifier
                                .clearAndSetSemantics { hideFromAccessibility() }
                                .focusProperties {
                                    canFocus = false
                                    onEnter = { cancelFocusChange() }
                                }
                                .focusGroup()
                        } else {
                            Modifier
                        }
                    )
            ) {
                content()
            }

            // In compact push-aside mode, the visible slice of the pushed screen intercepts taps
            // to close the drawer rather than forwarding clicks to the obscured content.
            if (slidesAside && isRevealed) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                            role = Role.Button
                        ) {
                            scope.launch { state.close(currentReduceMotion) }
                        }
                        .semantics { contentDescription = closeDescription }
                )
            }
        }

        // Overlay scrim (expanded/tablet or Reduce Motion).
        if (!slidesAside && isRevealed) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .zIndex(1f)
                    .graphicsLayer { alpha = state.progress.value.coerceIn(0f, 1f) }
                    .background(scrimColor)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        role = Role.Button
                    ) {
                        scope.launch { state.close(currentReduceMotion) }
                    }
                    .semantics { contentDescription = closeDescription }
            )
        }

        // Sidebar drawer column: only composed when revealed so a closed drawer has zero
        // layout cost and zero TalkBack reach.
        if (isRevealed && drawerWidthDp > 0.dp) {
            Box(
                modifier = Modifier
                    .align(Alignment.CenterStart)
                    .fillMaxHeight()
                    .width(drawerWidthDp)
                    .zIndex(if (slidesAside) 1f else 2f)
                    .semantics {
                        isTraversalGroup = true
                        paneTitle = drawerPaneTitle
                    }
                    .graphicsLayer {
                        val p = state.progress.value.coerceIn(0f, 1f)
                        if (slidesAside) {
                            translationX = AidenDrawerGeometry.drawerOffsetPx(
                                progress = p,
                                widthPx = drawerWidthPx,
                                reduceMotion = false,
                                isRtl = isRtl
                            )
                            alpha = 1f
                            shadowElevation = 0f
                            shape = RectangleShape
                            clip = false
                        } else if (reduceMotion) {
                            translationX = 0f
                            alpha = p
                            shadowElevation = 12.dp.toPx() * p
                            shape = RoundedCornerShape(
                                topEnd = AidenDrawerGeometry.PUSHED_CARD_CORNER_DP.dp,
                                bottomEnd = AidenDrawerGeometry.PUSHED_CARD_CORNER_DP.dp
                            )
                            clip = true
                        } else {
                            translationX = AidenDrawerGeometry.overlayDrawerOffsetPx(
                                progress = p,
                                widthPx = drawerWidthPx,
                                reduceMotion = false,
                                isRtl = isRtl
                            )
                            alpha = 1f
                            shadowElevation = 12.dp.toPx() * p
                            shape = RoundedCornerShape(
                                topEnd = AidenDrawerGeometry.PUSHED_CARD_CORNER_DP.dp,
                                bottomEnd = AidenDrawerGeometry.PUSHED_CARD_CORNER_DP.dp
                            )
                            clip = true
                        }
                    }
                    .background(palette.sidebar)
            ) {
                drawerContent()
            }
        }
    }

    // Registered after main content and only while revealed so pressing Back always closes
    // the drawer before any nested navigation host or detail screen intercepts it.
    if (isRevealed) {
        BackHandler {
            scope.launch { state.close(currentReduceMotion) }
        }
    }
}
