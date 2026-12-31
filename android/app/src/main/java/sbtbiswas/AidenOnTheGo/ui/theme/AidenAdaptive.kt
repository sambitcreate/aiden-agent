package sbtbiswas.AidenOnTheGo.ui.theme

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.NavigationRailItemDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.adaptive.currentWindowAdaptiveInfo
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIconGlyph
import sbtbiswas.AidenOnTheGo.features.shell.aidenSidebarSecondaryInk

/**
 * Aiden's window width buckets, following the Material 3 window size classes:
 * phones in portrait are [Compact], small tablets and unfolded foldables in
 * portrait are [Medium], and tablets, large foldables, and desktop windows are
 * [Expanded]. Larger M3 classes collapse into [Expanded] because no Aiden layout
 * changes beyond it.
 */
enum class AidenWindowWidthClass {
    Compact,
    Medium,
    Expanded;

    companion object {
        val MediumMinWidth: Dp = 600.dp
        val ExpandedMinWidth: Dp = 840.dp

        fun forWidth(width: Dp): AidenWindowWidthClass = when {
            width < MediumMinWidth -> Compact
            width < ExpandedMinWidth -> Medium
            else -> Expanded
        }
    }
}

/** Material 3 adaptive layout class used by the shell's navigation and split-view rules. */
enum class AidenAdaptiveLayoutClass {
    COMPACT,
    MEDIUM,
    EXPANDED;

    companion object {
        val MediumMinWidth: Dp = AidenWindowWidthClass.MediumMinWidth
        val ExpandedMinWidth: Dp = AidenWindowWidthClass.ExpandedMinWidth

        fun forWidth(width: Dp): AidenAdaptiveLayoutClass = when {
            width < MediumMinWidth -> COMPACT
            width < ExpandedMinWidth -> MEDIUM
            else -> EXPANDED
        }
    }
}

fun AidenWindowWidthClass.toAdaptiveLayoutClass(): AidenAdaptiveLayoutClass = when (this) {
    AidenWindowWidthClass.Compact -> AidenAdaptiveLayoutClass.COMPACT
    AidenWindowWidthClass.Medium -> AidenAdaptiveLayoutClass.MEDIUM
    AidenWindowWidthClass.Expanded -> AidenAdaptiveLayoutClass.EXPANDED
}

fun AidenAdaptiveLayoutClass.toWindowWidthClass(): AidenWindowWidthClass = when (this) {
    AidenAdaptiveLayoutClass.COMPACT -> AidenWindowWidthClass.Compact
    AidenAdaptiveLayoutClass.MEDIUM -> AidenWindowWidthClass.Medium
    AidenAdaptiveLayoutClass.EXPANDED -> AidenWindowWidthClass.Expanded
}

/** A hinge or fold boundary in window coordinates, expressed in dp. */
@Immutable
data class AidenHingeBoundsDp(
    val left: Dp,
    val top: Dp,
    val right: Dp,
    val bottom: Dp
)

/**
 * Everything an adaptive Aiden layout reads from the window: its width class plus
 * the foldable posture (`isTabletop`, vertical separating hinges, and their bounds).
 */
@Immutable
data class AidenAdaptiveLayout(
    val layoutClass: AidenAdaptiveLayoutClass,
    val isTabletop: Boolean = false,
    val hasVerticalHinge: Boolean = false,
    val hingeBoundsDp: List<AidenHingeBoundsDp> = emptyList()
) {
    /** Expanded windows and vertical-hinge foldables have room for list + detail side by side. */
    val supportsSplitView: Boolean
        get() = layoutClass == AidenAdaptiveLayoutClass.EXPANDED || hasVerticalHinge

    /** Medium and expanded layouts use the navigation rail instead of a bottom bar. */
    val usesNavigationRail: Boolean
        get() = layoutClass != AidenAdaptiveLayoutClass.COMPACT

    companion object {
        fun forWidth(
            width: Dp,
            isTabletop: Boolean = false,
            hasVerticalHinge: Boolean = false,
            hingeBoundsDp: List<AidenHingeBoundsDp> = emptyList()
        ): AidenAdaptiveLayout = AidenAdaptiveLayout(
            layoutClass = AidenAdaptiveLayoutClass.forWidth(width),
            isTabletop = isTabletop,
            hasVerticalHinge = hasVerticalHinge,
            hingeBoundsDp = hingeBoundsDp
        )
    }
}

/**
 * Overrides the window width class for a subtree, for previews and tests. Left
 * unset, [currentAidenWindowWidthClass] reads the real window.
 */
val LocalAidenWindowClass = compositionLocalOf<AidenWindowWidthClass?> { null }

/** Overrides the full adaptive layout for a subtree, for previews and tests. */
val LocalAidenAdaptiveLayout = compositionLocalOf<AidenAdaptiveLayout?> { null }

/**
 * The width class of the window the composition is in, honoring [LocalAidenWindowClass].
 * A vertical separating hinge (an unfolded book foldable) always yields the split-capable
 * [AidenWindowWidthClass.Expanded] layout, even when the window's width bucket is narrower.
 */
@Composable
fun currentAidenWindowWidthClass(): AidenWindowWidthClass {
    LocalAidenWindowClass.current?.let { return it }
    val info = currentWindowAdaptiveInfo()
    if (info.windowPosture.hingeList.any { it.isVertical && it.isSeparating }) {
        return AidenWindowWidthClass.Expanded
    }
    return AidenWindowWidthClass.forWidth(info.windowSizeClass.minWidthDp.dp)
}

/** The adaptive layout of the window, including foldable posture and hinge bounds. */
@Composable
fun currentAidenAdaptiveLayout(): AidenAdaptiveLayout {
    LocalAidenAdaptiveLayout.current?.let { return it }
    val info = currentWindowAdaptiveInfo()
    val posture = info.windowPosture
    val density = LocalDensity.current
    val layoutClass = LocalAidenWindowClass.current?.toAdaptiveLayoutClass()
        ?: AidenAdaptiveLayoutClass.forWidth(info.windowSizeClass.minWidthDp.dp)
    val hasVerticalHinge = posture.hingeList.any { it.isVertical && it.isSeparating }
    return AidenAdaptiveLayout(
        layoutClass = layoutClass,
        isTabletop = posture.isTabletop,
        hasVerticalHinge = hasVerticalHinge,
        hingeBoundsDp = posture.hingeList.map { it.bounds.toHingeBoundsDp(density) }
    )
}

private fun Rect.toHingeBoundsDp(density: Density): AidenHingeBoundsDp = with(density) {
    AidenHingeBoundsDp(
        left = left.toDp(),
        top = top.toDp(),
        right = right.toDp(),
        bottom = bottom.toDp()
    )
}

/** Longest comfortable line for transcripts, lists, and forms (M3 recommends
 * 840–1040dp; this matches the desktop's default chat width).
 */
val AidenReadableMaxWidth: Dp = 840.dp

/**
 * Caps content at [maxWidth] and centers it in the space it is given. Below the
 * cap the content fills that space exactly as before, so phone layouts do not
 * change; on wide windows lines stop stretching edge to edge. It follows the
 * measured space rather than the window class, so split-screen and multi-pane
 * hosts get the right answer too.
 *
 * Put it after modifiers that should stay full width (backgrounds, system bar
 * insets) and before ones that belong to the content (gutters, scroll).
 */
fun Modifier.aidenReadableWidth(maxWidth: Dp = AidenReadableMaxWidth): Modifier = this
    .fillMaxWidth()
    .wrapContentWidth(Alignment.CenterHorizontally)
    .widthIn(max = maxWidth)
    .fillMaxWidth()

/** The shell's four primary tabs, in iOS sidebar and Material rail order. */
enum class AidenNavigationTab(@param:StringRes val labelRes: Int) {
    CHATS(R.string.navigation_rail_chats),
    INBOX(R.string.navigation_rail_inbox),
    BOTS(R.string.navigation_rail_bots),
    WORKSPACES(R.string.navigation_rail_workspaces)
}

/**
 * The Material 3 adaptive navigation rail for tablet and foldable windows. It mirrors
 * iOS's sidebar: the four primary tabs (Chats, Inbox, Bots, Workspaces) plus Search,
 * Settings, and Computers actions. Compact windows keep their bottom navigation and
 * render nothing here.
 */
@Composable
fun AidenNavigationRail(
    selectedTab: AidenNavigationTab,
    onSelectTab: (AidenNavigationTab) -> Unit,
    onSearch: () -> Unit,
    onSettings: () -> Unit,
    onMachines: () -> Unit,
    modifier: Modifier = Modifier,
    adaptiveLayout: AidenAdaptiveLayout = currentAidenAdaptiveLayout(),
    needsYouCount: Int = 0
) {
    if (!adaptiveLayout.usesNavigationRail) return
    val palette = AidenTheme.palette
    val colors = aidenRailItemColors()
    val safeNeedsYouCount = needsYouCount.coerceAtLeast(0)
    val badgeLabel = if (safeNeedsYouCount > 99) {
        stringResource(R.string.dock_badge_overflow)
    } else {
        safeNeedsYouCount.toString()
    }
    NavigationRail(
        modifier = modifier.fillMaxHeight().width(
            if (adaptiveLayout.layoutClass == AidenAdaptiveLayoutClass.EXPANDED) 88.dp else 80.dp
        ),
        containerColor = palette.sidebar,
        contentColor = palette.foreground
    ) {
        Column(
            modifier = Modifier
                .fillMaxHeight()
                .fillMaxWidth()
                .verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            NavigationRailItem(
                selected = false,
                onClick = onSearch,
                icon = { Icon(Icons.Outlined.Search, contentDescription = null) },
                label = { Text(stringResource(R.string.navigation_rail_search)) },
                colors = colors
            )
            AidenNavigationTab.entries.forEach { tab ->
                val selected = tab == selectedTab
                NavigationRailItem(
                    selected = selected,
                    onClick = { onSelectTab(tab) },
                    icon = {
                        if (tab == AidenNavigationTab.INBOX && safeNeedsYouCount > 0) {
                            BadgedBox(
                                badge = {
                                    Badge(
                                        containerColor = palette.dangerFill.fill,
                                        contentColor = palette.dangerFill.content
                                    ) {
                                        Text(badgeLabel)
                                    }
                                }
                            ) {
                                AidenNavigationTabIcon(tab, selected, palette)
                            }
                        } else {
                            AidenNavigationTabIcon(tab, selected, palette)
                        }
                    },
                    label = { Text(stringResource(tab.labelRes)) },
                    colors = colors
                )
            }
            Spacer(Modifier.height(8.dp))
            HorizontalDivider(
                color = MaterialTheme.colorScheme.outlineVariant,
                modifier = Modifier.padding(vertical = 6.dp).width(40.dp).align(Alignment.CenterHorizontally)
            )
            NavigationRailItem(
                selected = false,
                onClick = onSettings,
                icon = { Icon(Icons.Outlined.Settings, contentDescription = null) },
                label = { Text(stringResource(R.string.navigation_rail_settings)) },
                colors = colors
            )
            NavigationRailItem(
                selected = false,
                onClick = onMachines,
                icon = { Icon(Icons.Outlined.Devices, contentDescription = null) },
                label = { Text(stringResource(R.string.navigation_rail_machines)) },
                colors = colors
            )
            Spacer(Modifier.height(8.dp))
        }
    }
}

/** Unselected Navigation Rail ink meeting >= 4.5:1 contrast over `palette.sidebar`. */
internal fun aidenNavigationRailUnselectedInk(palette: AidenPalette): Color =
    aidenSidebarSecondaryInk(palette)

@Composable
private fun aidenRailItemColors(): androidx.compose.material3.NavigationRailItemColors {
    val palette = AidenTheme.palette
    val unselectedInk = aidenNavigationRailUnselectedInk(palette)
    return NavigationRailItemDefaults.colors(
        selectedIconColor = palette.accent,
        selectedTextColor = palette.foreground,
        indicatorColor = palette.accent.copy(alpha = 0.12f),
        unselectedIconColor = unselectedInk,
        unselectedTextColor = unselectedInk
    )
}

@Composable
private fun AidenNavigationTabIcon(
    tab: AidenNavigationTab,
    selected: Boolean,
    palette: AidenPalette
) {
    val tint = if (selected) palette.accent else aidenNavigationRailUnselectedInk(palette)
    when (tab) {
        AidenNavigationTab.CHATS -> Icon(
            imageVector = Icons.Outlined.ChatBubbleOutline,
            contentDescription = null,
            tint = tint
        )
        AidenNavigationTab.INBOX -> AidenNavIconGlyph(
            icon = AidenNavIcon.INBOX,
            selected = selected,
            tint = tint
        )
        AidenNavigationTab.BOTS -> AidenNavIconGlyph(
            icon = AidenNavIcon.BOTS,
            selected = selected,
            tint = tint
        )
        AidenNavigationTab.WORKSPACES -> AidenNavIconGlyph(
            icon = AidenNavIcon.WORKSPACES,
            selected = selected,
            tint = tint
        )
    }
}
