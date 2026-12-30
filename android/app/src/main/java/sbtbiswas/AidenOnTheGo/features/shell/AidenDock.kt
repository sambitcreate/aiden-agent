package sbtbiswas.AidenOnTheGo.features.shell

import android.os.SystemClock
import androidx.annotation.StringRes
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChatBubble
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.SmartToy
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.dismiss
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSemanticAvatarView
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIconGlyph
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentKind
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedPopover
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenModalDismiss
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import kotlin.math.abs

/** The dock tab's localized title, shared with the drawer and accessibility labels. */
@StringRes
internal fun aidenTabTitleRes(tab: AidenAppTabV3): Int = when (tab) {
    AidenAppTabV3.CHATS -> R.string.dock_tab_chats
    AidenAppTabV3.BOTS -> R.string.dock_tab_bots
    AidenAppTabV3.WORKSPACES -> R.string.dock_tab_workspaces
    AidenAppTabV3.INBOX -> R.string.dock_tab_inbox
}

/** Numeric badge text shared across badge call sites. */
@Composable
internal fun aidenBadgeCountLabel(count: Int): String {
    val safe = count.coerceAtLeast(0)
    return if (safe > 99) stringResource(R.string.dock_badge_overflow) else safe.toString()
}

/** Bar tabs that sit directly on the 3-slot dock and support long-press recents. */
internal fun aidenDockSupportsRecents(tab: AidenAppTabV3): Boolean = when (tab) {
    AidenAppTabV3.CHATS, AidenAppTabV3.BOTS, AidenAppTabV3.WORKSPACES -> true
    AidenAppTabV3.INBOX -> false
}

/** Whether a tab's recents popover is supported (all four shell tabs including INBOX, matching iOS). */
internal fun aidenDockRecentsPopoverEnabled(tab: AidenAppTabV3): Boolean = when (tab) {
    AidenAppTabV3.CHATS, AidenAppTabV3.BOTS, AidenAppTabV3.WORKSPACES, AidenAppTabV3.INBOX -> true
}

/**
 * Resolves which recents list should open when [tappedBarTab] is re-tapped or long-pressed while
 * [selection] is active: when the Inbox filter is active under the Chats slot, opens INBOX recents.
 */
internal fun aidenDockRecentsTabFor(
    tappedBarTab: AidenAppTabV3,
    selection: AidenAppTabV3
): AidenAppTabV3 =
    if (tappedBarTab == AidenAppTabV3.CHATS && selection == AidenAppTabV3.INBOX) {
        AidenAppTabV3.INBOX
    } else {
        tappedBarTab
    }

/**
 * Pure geometry and loupe-sizing helpers for horizontal scrubbing across the 3-slot dock,
 * matching iOS `AidenDockScrubbing` (`ios/AidenOnTheGo/Features/Shell/AidenDock.swift`).
 */
object AidenDockScrubbing {
    const val TRACK_MAX_WIDTH_DP: Float = 264f
    const val RESTING_PILL_WIDTH_DP: Float = 66f
    const val RESTING_PILL_HEIGHT_DP: Float = 41f
    const val RUBBER_BAND_FACTOR: Float = 0.25f
    const val POST_SCRUB_TAP_SUPPRESSION_MILLIS: Long = 260L
    /** iOS-aligned 300ms post-scrub tap suppression window used by [AidenDockTrack]. */
    const val IOS_POST_SCRUB_TAP_SUPPRESSION_MILLIS: Long = 300L

    /** Resolves the bar tab whose slot center is nearest to [x]. */
    fun tabAtX(x: Float, slotCentersX: Map<AidenAppTabV3, Float>): AidenAppTabV3? =
        slotCentersX.minByOrNull { (_, center) -> abs(center - x) }?.key

    /** Computes the visual center X for [tab] inside a [trackWidthPx] wide 3-slot track. */
    fun slotCenterX(tab: AidenAppTabV3, trackWidthPx: Float, isRtl: Boolean = false): Float {
        if (trackWidthPx <= 0f) return 0f
        val tabs = AidenAppTabV3.barTabs
        val rawIndex = tabs.indexOf(tab.barTab).coerceAtLeast(0)
        val visualIndex = if (isRtl) (tabs.size - 1) - rawIndex else rawIndex
        val slotWidth = trackWidthPx / tabs.size
        return slotWidth * (visualIndex + 0.5f)
    }

    /** Keeps [x] exact inside `[minX, maxX]` and applies rubber-band damping beyond either end. */
    fun clampedCenterX(
        x: Float,
        minX: Float,
        maxX: Float,
        rubberBandFactor: Float = RUBBER_BAND_FACTOR
    ): Float {
        val lower = minOf(minX, maxX)
        val upper = maxOf(minX, maxX)
        return when {
            x < lower -> lower - (lower - x) * rubberBandFactor
            x > upper -> upper + (x - upper) * rubberBandFactor
            else -> x
        }
    }

    /** Computes the loupe pill width in dp from resting width, lift `[0..1]`, and drag velocity. */
    fun lensWidthDp(
        baseWidthDp: Float,
        lift: Float,
        velocityDpPerSec: Float,
        reduceMotion: Boolean
    ): Float {
        if (reduceMotion) return baseWidthDp
        val clampedLift = lift.coerceIn(0f, 1f)
        return baseWidthDp + clampedLift * 6f + minOf(18f, abs(velocityDpPerSec) * 0.018f)
    }

    /** Computes the loupe pill height in dp from resting height and lift `[0..1]`. */
    fun lensHeightDp(
        baseHeightDp: Float = RESTING_PILL_HEIGHT_DP,
        lift: Float,
        reduceMotion: Boolean
    ): Float {
        if (reduceMotion) return baseHeightDp
        return baseHeightDp + lift.coerceIn(0f, 1f) * 5f
    }

    /**
     * Computes the physical pill rectangle (left-origin coordinates in pixels) for drawing inside
     * `Modifier.drawBehind` on the full-width dock track, guaranteeing identical centering in LTR
     * and RTL without layout-direction offset drift.
     */
    fun pillRectPx(
        centerXPx: Float,
        trackHeightPx: Float,
        pillWidthPx: Float,
        pillHeightPx: Float
    ): Rect {
        if (pillWidthPx <= 0f || pillHeightPx <= 0f || trackHeightPx <= 0f) return Rect.Zero
        val left = centerXPx - pillWidthPx * 0.5f
        val top = (trackHeightPx - pillHeightPx) * 0.5f
        return Rect(
            left = left,
            top = top,
            right = left + pillWidthPx,
            bottom = top + pillHeightPx
        )
    }

    /** True when a tap arrives inside the post-scrub suppression window. */
    fun shouldSuppressTap(
        nowMillis: Long,
        lastScrubEndedMillis: Long,
        windowMillis: Long = POST_SCRUB_TAP_SUPPRESSION_MILLIS
    ): Boolean =
        lastScrubEndedMillis > 0L && (nowMillis - lastScrubEndedMillis) in 0 until windowMillis
}

/**
 * Calm borderless icon-only dock matching iOS `AidenDock`:
 * - Three centered icon-only tabs (Chats, Bots, Workspaces) in a `264dp` max-width track
 * - Single neutral capsule pill (`66dp × 41dp`) that springs smoothly across slots on tap and
 *   lifts into a translucent loupe during horizontal drag/scrubbing with rubber-band clamping
 * - Crisp `8dp` red unread dot on Chats when `needsYouCount > 0` (TalkBack still reads the full count)
 * - Long-press on any bar tab opens the animated [AidenDockRecentsPopover]
 *
 * Auxiliary Search / New-Work circles are hidden by default (`showAuxiliaryActions = false`) to
 * keep the bottom bar clean and borderless like iOS.
 */
@Composable
fun AidenDock(
    selection: AidenAppTabV3,
    needsYouCount: Int,
    onSelect: (AidenAppTabV3) -> Unit,
    modifier: Modifier = Modifier,
    recents: List<AidenDockRecentItem> = emptyList(),
    onOpenRecent: (AidenDockRecentItem) -> Unit = {},
    onSearchClick: (() -> Unit)? = null,
    onNewWorkClick: (() -> Unit)? = null,
    onNewChatFooter: (() -> Unit)? = null,
    showAuxiliaryActions: Boolean = false
) {
    val haptics = LocalAidenHaptics.current
    var recentsTab by remember { mutableStateOf<AidenAppTabV3?>(null) }
    val selectedBarTab = selection.barTab
    val showsAux = showAuxiliaryActions && (onSearchClick != null || onNewWorkClick != null)
    val handleTabTap: (AidenAppTabV3) -> Unit = { tab ->
        if (tab.barTab == selectedBarTab) {
            val targetRecentsTab = aidenDockRecentsTabFor(tab, selection)
            if (aidenDockRecentsPopoverEnabled(targetRecentsTab)) {
                haptics.selection()
                recentsTab = if (recentsTab == targetRecentsTab) null else targetRecentsTab
            }
        } else {
            recentsTab = null
            haptics.selection()
            onSelect(tab)
        }
    }
    val handleTabLongPress: (AidenAppTabV3) -> Unit = { tab ->
        val targetRecentsTab = aidenDockRecentsTabFor(tab, selection)
        if (aidenDockRecentsPopoverEnabled(targetRecentsTab)) {
            haptics.selection()
            recentsTab = targetRecentsTab
        }
    }

    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(horizontal = 12.dp, vertical = 5.dp)
    ) {
        if (showsAux) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier.weight(1f)
                ) {
                    AidenDockTrack(
                        selection = selectedBarTab,
                        needsYouCount = needsYouCount,
                        onSelect = handleTabTap,
                        onLongPress = handleTabLongPress
                    )
                }
                if (onSearchClick != null) {
                    AidenDockCircularAction(
                        icon = Icons.Outlined.Search,
                        contentDescription = stringResource(R.string.dock_search_cd),
                        emphasized = false,
                        onClick = onSearchClick
                    )
                }
                if (onNewWorkClick != null) {
                    AidenDockCircularAction(
                        icon = Icons.Rounded.Add,
                        contentDescription = stringResource(R.string.dock_new_work_cd),
                        emphasized = true,
                        onClick = onNewWorkClick
                    )
                }
            }
        } else {
            AidenDockTrack(
                selection = selectedBarTab,
                needsYouCount = needsYouCount,
                onSelect = handleTabTap,
                onLongPress = handleTabLongPress
            )
        }
    }

    val openTab = recentsTab
    if (openTab != null) {
        val supportsFooter = openTab == AidenAppTabV3.CHATS || openTab == AidenAppTabV3.WORKSPACES
        AidenDockRecentsPopover(
            tab = openTab,
            recents = AidenDockRecents.forTab(openTab, recents),
            onOpen = { item ->
                recentsTab = null
                onOpenRecent(item)
            },
            onDismiss = { recentsTab = null },
            onNewChat = if (supportsFooter) {
                onNewChatFooter?.let { footer ->
                    {
                        recentsTab = null
                        footer()
                    }
                }
            } else {
                null
            }
        )
    }
}

@Composable
private fun AidenDockTrack(
    selection: AidenAppTabV3,
    needsYouCount: Int,
    onSelect: (AidenAppTabV3) -> Unit,
    onLongPress: (AidenAppTabV3) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    val density = LocalDensity.current
    val isRtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val scope = rememberCoroutineScope()

    val currentSelection by rememberUpdatedState(selection.barTab)
    val currentReduceMotion by rememberUpdatedState(reduceMotion)
    val currentOnSelect by rememberUpdatedState(onSelect)
    val currentIsRtl by rememberUpdatedState(isRtl)

    var trackWidthPx by remember { mutableIntStateOf(0) }
    val currentTrackWidthPx by rememberUpdatedState(trackWidthPx)
    var hasInitializedPill by remember { mutableStateOf(false) }
    var isScrubbing by remember { mutableStateOf(false) }
    var hoveredTab by remember { mutableStateOf<AidenAppTabV3?>(null) }
    // Read exclusively inside drawBehind so scrub velocity changes never trigger recomposition or relayout.
    val scrubVelocityState = remember { mutableFloatStateOf(0f) }
    var lastScrubEndedAtMs by remember { mutableLongStateOf(0L) }

    val pillCenterX = remember { Animatable(0f) }
    val pillLift = remember { Animatable(0f) }

    val selectionSpring = remember {
        spring<Float>(dampingRatio = 0.86f, stiffness = 420f)
    }

    // Keep the pill anchored to the selected slot whenever selection or layout width changes.
    LaunchedEffect(selection.barTab, trackWidthPx, isRtl, reduceMotion) {
        if (trackWidthPx <= 0 || isScrubbing) return@LaunchedEffect
        val targetX = AidenDockScrubbing.slotCenterX(selection.barTab, trackWidthPx.toFloat(), isRtl)
        if (!hasInitializedPill || reduceMotion) {
            pillCenterX.snapTo(targetX)
            pillLift.snapTo(0f)
            hasInitializedPill = true
        } else {
            val liftJob = launch {
                pillLift.animateTo(1f, selectionSpring)
                delay(140)
                if (!isScrubbing) {
                    pillLift.animateTo(0f, selectionSpring)
                }
            }
            pillCenterX.animateTo(targetX, selectionSpring)
            if (!isScrubbing) {
                liftJob.cancel()
                pillLift.animateTo(0f, selectionSpring)
            }
        }
    }

    val foregroundColor = palette.foreground
    val raisedColor = palette.raised

    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .widthIn(max = AidenDockScrubbing.TRACK_MAX_WIDTH_DP.dp)
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .onSizeChanged { trackWidthPx = it.width }
            // Draw resting neutral pill + lifted translucent loupe strictly in the draw phase
            // on the full-width track (x = 0f is always the physical left edge in LTR and RTL).
            .drawBehind {
                if (size.width <= 0f || size.height <= 0f) return@drawBehind
                val centerX = if (hasInitializedPill) {
                    pillCenterX.value
                } else {
                    AidenDockScrubbing.slotCenterX(currentSelection, size.width, currentIsRtl)
                }
                val lift = if (currentReduceMotion) 0f else pillLift.value.coerceIn(0f, 1f)
                val velocityDp = scrubVelocityState.floatValue
                val slotWidthDp = (size.width / AidenAppTabV3.barTabs.size).toDp().value
                val baseWidthDp = minOf(AidenDockScrubbing.RESTING_PILL_WIDTH_DP, slotWidthDp)
                val lensWidthPx = AidenDockScrubbing.lensWidthDp(
                    baseWidthDp = baseWidthDp,
                    lift = lift,
                    velocityDpPerSec = velocityDp,
                    reduceMotion = currentReduceMotion
                ).dp.toPx()
                val lensHeightPx = AidenDockScrubbing.lensHeightDp(
                    baseHeightDp = AidenDockScrubbing.RESTING_PILL_HEIGHT_DP,
                    lift = lift,
                    reduceMotion = currentReduceMotion
                ).dp.toPx()
                val rect = AidenDockScrubbing.pillRectPx(
                    centerXPx = centerX,
                    trackHeightPx = size.height,
                    pillWidthPx = lensWidthPx,
                    pillHeightPx = lensHeightPx
                )
                if (rect == Rect.Zero) return@drawBehind

                val corner = CornerRadius(rect.height * 0.5f, rect.height * 0.5f)
                val topLeft = Offset(rect.left, rect.top)
                val pillSize = Size(rect.width, rect.height)

                if (lift > 0.01f) {
                    val spread = 3.dp.toPx() * lift
                    val dy = 2.dp.toPx() * lift
                    val shadowHeight = rect.height + spread * 1.5f
                    drawRoundRect(
                        color = Color.Black.copy(alpha = 0.07f * lift),
                        topLeft = Offset(rect.left - spread, rect.top - spread * 0.5f + dy),
                        size = Size(rect.width + spread * 2f, shadowHeight),
                        cornerRadius = CornerRadius(shadowHeight * 0.5f, shadowHeight * 0.5f)
                    )
                }

                // Resting calm neutral fill (0.09f alpha), softening slightly as loupe lifts.
                drawRoundRect(
                    color = foregroundColor.copy(alpha = 0.09f * (1f - lift * 0.45f)),
                    topLeft = topLeft,
                    size = pillSize,
                    cornerRadius = corner
                )

                // Translucent lifted loupe surface + crisp hairline rim during flight/scrub.
                if (lift > 0.01f) {
                    drawRoundRect(
                        color = raisedColor.copy(alpha = 0.85f * lift),
                        topLeft = topLeft,
                        size = pillSize,
                        cornerRadius = corner
                    )
                    val strokePx = 0.75.dp.toPx()
                    val inset = strokePx * 0.5f
                    val innerRadius = (rect.height - strokePx) * 0.5f
                    drawRoundRect(
                        color = foregroundColor.copy(alpha = 0.10f * lift),
                        topLeft = Offset(rect.left + inset, rect.top + inset),
                        size = Size(rect.width - strokePx, rect.height - strokePx),
                        cornerRadius = CornerRadius(innerRadius, innerRadius),
                        style = Stroke(width = strokePx)
                    )
                }
            }
            .pointerInput(trackWidthPx, isRtl) {
                if (trackWidthPx <= 0) return@pointerInput
                val tabs = AidenAppTabV3.barTabs
                val slotCenters = tabs.associateWith { tab ->
                    AidenDockScrubbing.slotCenterX(tab, trackWidthPx.toFloat(), isRtl)
                }
                val minX = slotCenters.values.minOrNull() ?: 0f
                val maxX = slotCenters.values.maxOrNull() ?: trackWidthPx.toFloat()
                var currentScrubX = 0f
                val velocityTracker = VelocityTracker()

                try {
                    detectHorizontalDragGestures(
                        onDragStart = { startOffset ->
                            isScrubbing = true
                            currentScrubX = startOffset.x
                            velocityTracker.resetTracking()
                            val clamped = AidenDockScrubbing.clampedCenterX(currentScrubX, minX, maxX)
                            val startTab = AidenDockScrubbing.tabAtX(clamped, slotCenters) ?: currentSelection
                            hoveredTab = startTab
                            if (startTab != currentSelection) {
                                haptics.selection()
                            }
                            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                                pillCenterX.snapTo(clamped)
                            }
                            scope.launch {
                                if (currentReduceMotion) {
                                    pillLift.snapTo(0f)
                                } else {
                                    pillLift.animateTo(1f, selectionSpring)
                                }
                            }
                        },
                        onHorizontalDrag = { change, dragAmount ->
                            change.consume()
                            currentScrubX += dragAmount
                            velocityTracker.addPosition(change.uptimeMillis, change.position)
                            val velocityPx = velocityTracker.calculateVelocity().x
                            scrubVelocityState.floatValue = if (currentReduceMotion) 0f else velocityPx / density.density
                            val clamped = AidenDockScrubbing.clampedCenterX(currentScrubX, minX, maxX)
                            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                                pillCenterX.snapTo(clamped)
                            }
                            val nextHovered = AidenDockScrubbing.tabAtX(clamped, slotCenters)
                            if (nextHovered != null && nextHovered != hoveredTab) {
                                hoveredTab = nextHovered
                                haptics.selection()
                            }
                        },
                        onDragEnd = {
                            val targetTab = hoveredTab ?: currentSelection
                            isScrubbing = false
                            hoveredTab = null
                            scrubVelocityState.floatValue = 0f
                            lastScrubEndedAtMs = SystemClock.uptimeMillis()
                            val snapX = slotCenters[targetTab] ?: pillCenterX.value
                            scope.launch {
                                if (currentReduceMotion) {
                                    pillCenterX.snapTo(snapX)
                                    pillLift.snapTo(0f)
                                } else {
                                    launch { pillLift.animateTo(0f, selectionSpring) }
                                    pillCenterX.animateTo(snapX, selectionSpring)
                                }
                            }
                            if (targetTab != currentSelection) {
                                currentOnSelect(targetTab)
                            }
                        },
                        onDragCancel = {
                            isScrubbing = false
                            hoveredTab = null
                            scrubVelocityState.floatValue = 0f
                            lastScrubEndedAtMs = SystemClock.uptimeMillis()
                            val restX = slotCenters[currentSelection] ?: pillCenterX.value
                            scope.launch {
                                if (currentReduceMotion) {
                                    pillCenterX.snapTo(restX)
                                    pillLift.snapTo(0f)
                                } else {
                                    launch { pillLift.animateTo(0f, selectionSpring) }
                                    pillCenterX.animateTo(restX, selectionSpring)
                                }
                            }
                        }
                    )
                } finally {
                    if (isScrubbing) {
                        isScrubbing = false
                        hoveredTab = null
                        scrubVelocityState.floatValue = 0f
                        val fallbackX = AidenDockScrubbing.slotCenterX(
                            currentSelection,
                            currentTrackWidthPx.toFloat(),
                            currentIsRtl
                        )
                        scope.launch {
                            pillLift.snapTo(0f)
                            if (fallbackX > 0f) {
                                pillCenterX.snapTo(fallbackX)
                            }
                        }
                    }
                }
            }
    ) {
        // Three icon-only tab slots.
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .selectableGroup()
        ) {
            val activeVisualTab = if (isScrubbing) hoveredTab ?: selection.barTab else selection.barTab
            AidenAppTabV3.barTabs.forEach { tab ->
                AidenDockIconTab(
                    tab = tab,
                    selected = tab == selection.barTab,
                    highlighted = tab == activeVisualTab,
                    needsYouCount = if (tab == AidenAppTabV3.CHATS) needsYouCount else 0,
                    onClick = {
                        if (
                            !isScrubbing &&
                            !AidenDockScrubbing.shouldSuppressTap(
                                nowMillis = SystemClock.uptimeMillis(),
                                lastScrubEndedMillis = lastScrubEndedAtMs,
                                windowMillis = AidenDockScrubbing.IOS_POST_SCRUB_TAP_SUPPRESSION_MILLIS
                            )
                        ) {
                            onSelect(tab)
                        }
                    },
                    onLongClick = if (aidenDockRecentsPopoverEnabled(tab)) {
                        {
                            if (!isScrubbing) {
                                onLongPress(tab)
                            }
                        }
                    } else {
                        null
                    },
                    modifier = Modifier.weight(1f)
                )
            }
        }
    }
}

@Composable
private fun AidenDockIconTab(
    tab: AidenAppTabV3,
    selected: Boolean,
    highlighted: Boolean,
    needsYouCount: Int,
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val title = stringResource(aidenTabTitleRes(tab))
    val count = needsYouCount.coerceAtLeast(0)
    val description = if (tab == AidenAppTabV3.CHATS && count > 0) {
        stringResource(
            R.string.dock_tab_with_count,
            title,
            pluralStringResource(R.plurals.dock_chats_need_you, count, count)
        )
    } else {
        title
    }
    val longClickLabel = stringResource(R.string.dock_show_recents_cd)
    val iconTint = if (highlighted) palette.foreground else palette.secondary

    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .heightIn(min = 48.dp)
            .clip(CircleShape)
            .tactilePress(interaction, targetScale = 0.94f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, CircleShape) else Modifier)
            .combinedClickable(
                interactionSource = interaction,
                indication = ripple(bounded = false, radius = 26.dp),
                enabled = true,
                onClickLabel = null,
                role = Role.Tab,
                onLongClickLabel = if (onLongClick != null) longClickLabel else null,
                onLongClick = onLongClick,
                onDoubleClick = null,
                onClick = onClick
            )
            .semantics(mergeDescendants = true) {
                this.selected = selected
                contentDescription = description
            }
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(24.dp)
                .clearAndSetSemantics {}
        ) {
            when (tab) {
                AidenAppTabV3.CHATS, AidenAppTabV3.INBOX -> Icon(
                    imageVector = if (highlighted) Icons.Filled.ChatBubble else Icons.Outlined.ChatBubbleOutline,
                    contentDescription = null,
                    tint = iconTint,
                    modifier = Modifier.size(22.dp)
                )
                AidenAppTabV3.BOTS -> AidenNavIconGlyph(
                    icon = AidenNavIcon.BOTS,
                    selected = highlighted,
                    tint = iconTint,
                    modifier = Modifier.size(22.dp)
                )
                AidenAppTabV3.WORKSPACES -> AidenNavIconGlyph(
                    icon = AidenNavIcon.WORKSPACES,
                    selected = highlighted,
                    tint = iconTint,
                    modifier = Modifier.size(22.dp)
                )
            }
            if (tab == AidenAppTabV3.CHATS && count > 0) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .offset(x = 3.dp, y = (-2).dp)
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(palette.danger)
                )
            }
        }
    }
}

@Composable
private fun AidenDockCircularAction(
    icon: ImageVector,
    contentDescription: String,
    emphasized: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = CircleShape
    val fill = if (emphasized) palette.accentFill.fill else palette.raised.copy(alpha = 0.92f)
    val content = if (emphasized) palette.accentFill.content else palette.foreground
    val actionSize = if (emphasized) 52.dp else 48.dp
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(actionSize)
            .shadow(elevation = 6.dp, shape = shape, clip = false)
            .clip(shape)
            .background(fill)
            .then(
                when {
                    focused -> Modifier.border(2.dp, palette.focusRing, shape)
                    emphasized -> Modifier
                    else -> Modifier.border(
                        width = 0.75.dp,
                        color = palette.foreground.copy(alpha = 0.08f),
                        shape = shape
                    )
                }
            )
            .tactilePress(interaction, targetScale = 0.94f)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                enabled = true,
                onClickLabel = null,
                role = Role.Button,
                onClick = onClick
            )
            .semantics {
                this.role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = content,
            modifier = Modifier.size(22.dp)
        )
    }
}

/** The recents title for a tab's popover. */
@StringRes
private fun aidenRecentsTitleRes(tab: AidenAppTabV3): Int = when (tab) {
    AidenAppTabV3.CHATS -> R.string.dock_recents_title_chats
    AidenAppTabV3.BOTS -> R.string.dock_recents_title_bots
    AidenAppTabV3.WORKSPACES -> R.string.dock_recents_title_workspaces
    AidenAppTabV3.INBOX -> R.string.dock_recents_title_inbox
}

@StringRes
private fun aidenRecentsEmptyRes(tab: AidenAppTabV3): Int = when (tab) {
    AidenAppTabV3.CHATS -> R.string.dock_recents_empty_chats
    AidenAppTabV3.BOTS -> R.string.dock_recents_empty_bots
    AidenAppTabV3.WORKSPACES -> R.string.dock_recents_empty_workspaces
    AidenAppTabV3.INBOX -> R.string.dock_recents_empty_inbox
}

/**
 * Animated dock recents popover: rises smoothly above the dock (`scale 0.92 -> 1f` from bottom
 * center + fade + scrim fade; instant under Reduce Motion), listing up to four recent destinations
 * across connected Macs with an optional New chat action below a hairline.
 */
@Composable
fun AidenDockRecentsPopover(
    tab: AidenAppTabV3,
    recents: List<AidenDockRecentItem>,
    onOpen: (AidenDockRecentItem) -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    onNewChat: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val rows = remember(recents) { AidenDockRecents.merge(recents, AidenDockRecents.CAP) }
    val title = stringResource(aidenRecentsTitleRes(tab))
    val emptyText = stringResource(aidenRecentsEmptyRes(tab))
    val closeDescription = stringResource(R.string.dock_recents_close_cd)
    val newChatLabel = stringResource(
        if (tab == AidenAppTabV3.WORKSPACES) {
            R.string.dock_recents_new_workspace_chat
        } else {
            R.string.dock_recents_new_chat
        }
    )
    val alignment = when (tab) {
        AidenAppTabV3.WORKSPACES -> Alignment.BottomEnd
        AidenAppTabV3.BOTS -> Alignment.BottomCenter
        AidenAppTabV3.CHATS, AidenAppTabV3.INBOX -> Alignment.BottomStart
    }

    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }

    AidenAnimatedPopover(
        onDismissRequest = {
            val action = pendingAction
            pendingAction = null
            if (action != null) {
                action()
            } else {
                onDismiss()
            }
        },
        alignment = alignment,
        transformOrigin = TransformOrigin(0.5f, 1f)
    ) {
        val dismissModal = LocalAidenModalDismiss.current
        fun dismissAndRun(action: () -> Unit) {
            if (pendingAction != null) return
            pendingAction = action
            if (dismissModal != null) {
                dismissModal()
            } else {
                pendingAction = null
                action()
            }
        }

        Surface(
            modifier = modifier
                .navigationBarsPadding()
                .padding(start = 14.dp, end = 14.dp, top = 12.dp, bottom = 70.dp)
                .fillMaxWidth()
                .widthIn(max = 340.dp)
                .semantics {
                    paneTitle = title
                    dismiss(label = closeDescription) {
                        dismissModal?.invoke() ?: onDismiss()
                        true
                    }
                },
            shape = RoundedCornerShape(20.dp),
            color = palette.raised,
            contentColor = palette.foreground,
            tonalElevation = 0.dp,
            shadowElevation = 12.dp
        ) {
            Column(
                modifier = Modifier
                    .verticalScroll(rememberScrollState())
                    .padding(vertical = 6.dp)
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.secondary,
                    modifier = Modifier
                        .padding(horizontal = 16.dp, vertical = 8.dp)
                        .semantics { heading() }
                )
                if (rows.isEmpty()) {
                    Text(
                        text = emptyText,
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.secondary,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp)
                            .padding(horizontal = 16.dp, vertical = 12.dp)
                    )
                } else {
                    rows.forEach { item ->
                        AidenDockRecentRow(
                            item = item,
                            onClick = { dismissAndRun { onOpen(item) } }
                        )
                    }
                }
                if (onNewChat != null) {
                    HorizontalDivider(
                        color = MaterialTheme.colorScheme.outlineVariant,
                        modifier = Modifier.padding(horizontal = 16.dp)
                    )
                    val footerInteraction = remember { MutableInteractionSource() }
                    val footerFocused by footerInteraction.collectIsFocusedAsState()
                    val footerShape = MaterialTheme.shapes.medium
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp)
                            .clip(footerShape)
                            .tactilePress(footerInteraction, targetScale = 0.985f)
                            .then(
                                if (footerFocused) {
                                    Modifier.border(2.dp, palette.focusRing, footerShape)
                                } else {
                                    Modifier
                                }
                            )
                            .clickable(
                                interactionSource = footerInteraction,
                                indication = ripple(),
                                enabled = true,
                                onClickLabel = null,
                                role = Role.Button,
                                onClick = { dismissAndRun(onNewChat) }
                            )
                            .padding(horizontal = 16.dp, vertical = 10.dp)
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(22.dp)
                                .clip(CircleShape)
                                .background(palette.foreground)
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Add,
                                contentDescription = null,
                                tint = palette.raised,
                                modifier = Modifier.size(14.dp)
                            )
                        }
                        Text(
                            text = newChatLabel,
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.foreground
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenDockRecentRow(
    item: AidenDockRecentItem,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = MaterialTheme.shapes.medium
    val needsYouCd = stringResource(R.string.dock_recents_needs_you_cd)
    val runningCd = stringResource(R.string.dock_recents_running_cd)
    val statusDescription = when {
        item.needsYou -> needsYouCd
        item.isRunning -> runningCd
        else -> null
    }
    val rowDescription = buildList {
        add(item.title)
        item.subtitle?.takeIf { it.isNotBlank() }?.let(::add)
        item.machineName?.takeIf { it.isNotBlank() }?.let(::add)
        statusDescription?.let(::add)
    }.joinToString(", ")

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(shape)
            .tactilePress(interaction, targetScale = 0.985f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                enabled = true,
                onClickLabel = null,
                role = Role.Button,
                onClick = onClick
            )
            .semantics(mergeDescendants = true) {
                contentDescription = rowDescription
            }
            .padding(horizontal = 16.dp, vertical = 9.dp)
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(24.dp)
                .clearAndSetSemantics {}
        ) {
            when {
                item.resolvedKind == AidenDockRecentKind.BOT && item.botAvatar != null -> {
                    AidenBotSemanticAvatarView(
                        avatar = item.botAvatar,
                        name = item.title,
                        size = 24.dp,
                        working = item.isRunning
                    )
                }
                item.resolvedKind == AidenDockRecentKind.BOT -> Icon(
                    imageVector = Icons.Outlined.SmartToy,
                    contentDescription = null,
                    tint = palette.foreground,
                    modifier = Modifier.size(20.dp)
                )
                item.resolvedKind == AidenDockRecentKind.WORKSPACE -> Icon(
                    imageVector = Icons.Outlined.Folder,
                    contentDescription = null,
                    tint = palette.foreground,
                    modifier = Modifier.size(20.dp)
                )
                else -> Icon(
                    imageVector = Icons.Outlined.ChatBubbleOutline,
                    contentDescription = null,
                    tint = palette.foreground,
                    modifier = Modifier.size(20.dp)
                )
            }
        }
        Column(
            modifier = Modifier
                .weight(1f)
                .clearAndSetSemantics {}
        ) {
            Text(
                text = item.title,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            item.subtitle?.takeIf { it.isNotBlank() }?.let { subtitle ->
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        item.machineName?.takeIf { it.isNotBlank() }?.let { machine ->
            Text(
                text = machine,
                style = MaterialTheme.typography.labelSmall,
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .widthIn(max = 96.dp)
                    .clearAndSetSemantics {}
            )
        }
        // Waiting on the person outranks running, matching iOS `AidenDockRecent.Status`.
        if (item.needsYou) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .clip(CircleShape)
                    .background(palette.danger)
                    .clearAndSetSemantics {}
            )
        } else if (item.isRunning) {
            AidenWorkingIndicator(
                size = 12.dp,
                color = palette.accent,
                modifier = Modifier.clearAndSetSemantics {}
            )
        }
    }
}
