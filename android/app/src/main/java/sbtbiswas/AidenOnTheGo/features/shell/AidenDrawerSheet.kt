package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.BarChart
import androidx.compose.material.icons.outlined.Bolt
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Home
import androidx.compose.material.icons.outlined.Inbox
import androidx.compose.material.icons.outlined.Palette
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachineItem
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/**
 * The slide-out navigation drawer, matching iOS `AidenDrawerView` in the shell
 * it opens from every tab: a search entry at the top, the primary destinations
 * (Chats, Inbox, Scheduled Tasks, Usage), every paired computer with its pixel
 * art and live status, and Settings and Appearance in the footer.
 *
 * This is the M3 [ModalDrawerSheet] content. Wrap it in `ModalNavigationDrawer(
 * drawerState = drawerState, drawerContent = { AidenDrawerSheet(...) })` and
 * open/close the state from the tab lists' menu buttons. Every row is at least
 * 48dp tall, reads its text from `strings_dock_drawer.xml` in WCAG AA palette
 * ink, and exposes TalkBack headings and button roles.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenDrawerSheet(
    selectedTab: AidenAppTabV3,
    needsYouCount: Int,
    machines: List<AidenDrawerMachineItem>,
    onSelectTab: (AidenAppTabV3) -> Unit,
    onSearch: () -> Unit,
    onOpenScheduled: () -> Unit,
    onOpenUsage: () -> Unit,
    onOpenMachine: (AidenDrawerMachineItem) -> Unit,
    onAddComputer: () -> Unit,
    onManageComputers: () -> Unit,
    onOpenSettings: () -> Unit,
    onOpenAppearance: () -> Unit,
    modifier: Modifier = Modifier,
    usageEnabled: Boolean = true
) {
    val palette = AidenTheme.palette
    ModalDrawerSheet(
        modifier = modifier,
        drawerShape = RoundedCornerShape(
            topEnd = AidenShape.GroupOuter,
            bottomEnd = AidenShape.GroupOuter
        ),
        drawerContainerColor = palette.sidebar,
        drawerContentColor = palette.foreground,
        drawerTonalElevation = 0.dp,
        windowInsets = WindowInsets(0, 0, 0, 0)
    ) {
        AidenDrawerContent(
            selectedTab = selectedTab,
            needsYouCount = needsYouCount,
            machines = machines,
            onSelectTab = onSelectTab,
            onSearch = onSearch,
            onOpenScheduled = onOpenScheduled,
            onOpenUsage = onOpenUsage,
            onOpenMachine = onOpenMachine,
            onAddComputer = onAddComputer,
            onManageComputers = onManageComputers,
            onOpenSettings = onOpenSettings,
            onOpenAppearance = onOpenAppearance,
            usageEnabled = usageEnabled
        )
    }
}

/** The drawer's column content, reusable in a custom slide-out container. */
@Composable
fun AidenDrawerContent(
    selectedTab: AidenAppTabV3,
    needsYouCount: Int,
    machines: List<AidenDrawerMachineItem>,
    onSelectTab: (AidenAppTabV3) -> Unit,
    onSearch: () -> Unit,
    onOpenScheduled: () -> Unit,
    onOpenUsage: () -> Unit,
    onOpenMachine: (AidenDrawerMachineItem) -> Unit,
    onAddComputer: () -> Unit,
    onManageComputers: () -> Unit,
    onOpenSettings: () -> Unit,
    onOpenAppearance: () -> Unit,
    modifier: Modifier = Modifier,
    usageEnabled: Boolean = true
) {
    Column(
        modifier = modifier
            .fillMaxSize()
            .background(AidenTheme.palette.sidebar)
            .statusBarsPadding()
    ) {
        AidenDrawerSearchEntry(
            onClick = onSearch,
            modifier = Modifier.padding(start = 14.dp, end = 14.dp, top = 12.dp, bottom = 8.dp)
        )
        Column(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .navigationBarsPadding()
                .padding(horizontal = 10.dp)
                .padding(bottom = 12.dp)
        ) {
            AidenDrawerRow(
                icon = Icons.Outlined.Home,
                title = stringResource(aidenTabTitleRes(AidenAppTabV3.CHATS)),
                selected = selectedTab == AidenAppTabV3.CHATS,
                onClick = { onSelectTab(AidenAppTabV3.CHATS) }
            )
            AidenDrawerRow(
                icon = Icons.Outlined.Inbox,
                title = stringResource(aidenTabTitleRes(AidenAppTabV3.INBOX)),
                selected = selectedTab == AidenAppTabV3.INBOX,
                onClick = { onSelectTab(AidenAppTabV3.INBOX) },
                trailing = if (needsYouCount > 0) {
                    { AidenDrawerCountBadge(count = needsYouCount) }
                } else {
                    null
                }
            )
            AidenDrawerRow(
                icon = Icons.Outlined.Schedule,
                title = stringResource(R.string.drawer_nav_scheduled),
                onClick = onOpenScheduled
            )
            AidenDrawerRow(
                icon = Icons.Outlined.BarChart,
                title = stringResource(R.string.drawer_nav_usage),
                enabled = usageEnabled,
                onClick = onOpenUsage
            )

            AidenDrawerDivider()
            AidenDrawerSectionHeader(stringResource(R.string.drawer_section_computers))
            machines.forEach { machine ->
                AidenDrawerMachineRow(
                    machine = machine,
                    onClick = { onOpenMachine(machine) }
                )
            }
            AidenDrawerRow(
                icon = Icons.Outlined.Add,
                title = stringResource(R.string.drawer_add_computer),
                onClick = onAddComputer
            )
            AidenDrawerRow(
                icon = Icons.Outlined.Devices,
                title = stringResource(R.string.drawer_manage_computers),
                onClick = onManageComputers
            )

            AidenDrawerDivider()
            AidenDrawerSectionHeader(stringResource(R.string.drawer_section_preferences))
            AidenDrawerRow(
                icon = Icons.Outlined.Settings,
                title = stringResource(R.string.drawer_settings),
                onClick = onOpenSettings
            )
            AidenDrawerRow(
                icon = Icons.Outlined.Palette,
                title = stringResource(R.string.drawer_appearance),
                onClick = onOpenAppearance
            )
        }
    }
}

@Composable
private fun AidenDrawerSearchEntry(
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = MaterialTheme.shapes.large
    val placeholder = stringResource(R.string.drawer_search_placeholder)
    val description = stringResource(R.string.drawer_search_cd)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(shape)
            .background(MaterialTheme.colorScheme.surfaceContainerHigh)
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
            .semantics { contentDescription = description }
            .padding(horizontal = 14.dp, vertical = 10.dp)
    ) {
        Icon(
            imageVector = Icons.Outlined.Search,
            contentDescription = null,
            tint = palette.foreground,
            modifier = Modifier.size(20.dp)
        )
        Text(
            text = placeholder,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.foreground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.clearAndSetSemantics {}
        )
    }
}

@Composable
private fun AidenDrawerSectionHeader(
    title: String,
    modifier: Modifier = Modifier
) {
    Text(
        text = title,
        style = MaterialTheme.typography.titleSmall,
        fontWeight = FontWeight.SemiBold,
        color = AidenTheme.palette.foreground,
        modifier = modifier
            .fillMaxWidth()
            .padding(start = 14.dp, end = 14.dp, top = 14.dp, bottom = 6.dp)
            .semantics { heading() }
    )
}

@Composable
private fun AidenDrawerDivider() {
    HorizontalDivider(
        color = MaterialTheme.colorScheme.outlineVariant,
        modifier = Modifier.padding(horizontal = 10.dp, vertical = 10.dp)
    )
}

@Composable
private fun AidenDrawerRow(
    icon: ImageVector,
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    selected: Boolean = false,
    enabled: Boolean = true,
    contentDescription: String? = null,
    trailing: (@Composable () -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = MaterialTheme.shapes.medium
    val container by animateColorAsState(
        targetValue = if (selected) palette.foreground.copy(alpha = 0.09f) else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "drawer_row_container"
    )
    val ink = palette.foreground
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(shape)
            .background(container)
            .tactilePress(interaction, targetScale = 0.985f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                enabled = enabled,
                onClickLabel = null,
                role = Role.Button,
                onClick = onClick
            )
            .then(
                if (contentDescription != null || selected) {
                    Modifier.semantics(mergeDescendants = true) {
                        if (selected) this.selected = true
                        if (contentDescription != null) this.contentDescription = contentDescription
                    }
                } else {
                    Modifier
                }
            )
            .padding(horizontal = 14.dp, vertical = 12.dp)
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = ink,
            modifier = Modifier.size(22.dp)
        )
        Text(
            text = title,
            style = MaterialTheme.typography.bodyLarge,
            color = ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier
                .weight(1f)
                .then(
                    if (contentDescription != null) Modifier.clearAndSetSemantics {} else Modifier
                )
        )
        if (contentDescription != null) {
            Box(modifier = Modifier.clearAndSetSemantics {}) {
                trailing?.invoke()
            }
        } else {
            trailing?.invoke()
        }
    }
}

@Composable
private fun AidenDrawerMachineRow(
    machine: AidenDrawerMachineItem,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val online = machine.isOnline && !machine.isRevoked
    val statusText = stringResource(
        if (online) R.string.drawer_machine_online else R.string.drawer_machine_offline
    )
    val keepAwakeText = stringResource(R.string.drawer_machine_keep_awake_cd)
    val activeRunsText = if (machine.activeRunsCount > 0) {
        pluralStringResource(
            R.plurals.drawer_machine_active_runs,
            machine.activeRunsCount,
            machine.activeRunsCount
        )
    } else {
        null
    }
    val needsYouText = if (machine.needsYouCount > 0) {
        pluralStringResource(
            R.plurals.drawer_machine_needs_you,
            machine.needsYouCount,
            machine.needsYouCount
        )
    } else {
        null
    }
    val description = buildList {
        add(machine.name)
        add(statusText)
        if (machine.keepAwakeActive) add(keepAwakeText)
        if (activeRunsText != null) add(activeRunsText)
        if (needsYouText != null) add(needsYouText)
    }.joinToString(", ")
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = MaterialTheme.shapes.medium
    Box(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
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
            .semantics(mergeDescendants = true) { contentDescription = description }
            .padding(horizontal = 14.dp, vertical = 8.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .clearAndSetSemantics {}
        ) {
            AidenMachineIcon(
                kind = machine.machineKind,
                finish = machine.machineFinish,
                size = 38.dp,
                isOnline = online
            )
            Text(
                text = machine.name,
                style = MaterialTheme.typography.bodyLarge,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f)
            )
            if (machine.keepAwakeActive) {
                Icon(
                    imageVector = Icons.Outlined.Bolt,
                    contentDescription = null,
                    tint = palette.successText,
                    modifier = Modifier.size(18.dp)
                )
            }
            if (activeRunsText != null) {
                Surface(
                    shape = CircleShape,
                    color = palette.accent.copy(alpha = 0.12f),
                    contentColor = palette.foreground
                ) {
                    Text(
                        text = activeRunsText,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.foreground,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp)
                    )
                }
            }
            if (machine.needsYouCount > 0) {
                AidenDrawerCountBadge(count = machine.needsYouCount)
            }
        }
    }
}

@Composable
private fun AidenDrawerCountBadge(count: Int, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    val safe = count.coerceAtLeast(0)
    val label = aidenBadgeCountLabel(safe)
    val description = pluralStringResource(R.plurals.dock_chats_need_you, safe, safe)
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .heightIn(min = 18.dp)
            .widthIn(min = 18.dp)
            .clip(CircleShape)
            .background(palette.dangerFill.fill)
            .clearAndSetSemantics { contentDescription = description }
            .padding(horizontal = 5.dp, vertical = 1.dp)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.dangerFill.content,
            maxLines = 1
        )
    }
}
