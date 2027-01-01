package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.BarChart
import androidx.compose.material.icons.outlined.Bolt
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.SmartToy
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachineItem
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPin
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinKind
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.exponentialVerticalScrim
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/**
 * The slide-out navigation drawer matching iOS `AidenDrawerView`:
 * - Clean top navigation shortcuts (`Scheduled`, `Usage`, `Computers`)
 * - Calm typography-led `Recents` list (up to 12 chats + `Show all chats`) and compact `Computers`
 * - Floating bottom bar over a soft progressive fade: solid accent `+ New` / `+ Add` pill on the
 *   leading edge and paired `Search` + `Settings` capsule on the trailing edge.
 *
 * Wraps [AidenDrawerContent] in an M3 [ModalDrawerSheet] for legacy callers; new push-aside
 * layouts place [AidenDrawerContent] directly inside [AidenPushDrawerContainer].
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
    usageEnabled: Boolean = true,
    recentChats: List<AidenDockRecentItem> = emptyList(),
    onOpenRecent: ((AidenDockRecentItem) -> Unit)? = null,
    onShowAllChats: (() -> Unit)? = null,
    onNewChat: (() -> Unit)? = null,
    onOpenComputersSheet: (() -> Unit)? = null,
    pinnedItems: List<AidenDrawerPinRow> = emptyList(),
    onOpenPin: ((AidenDrawerPinRow) -> Unit)? = null,
    onUnpin: ((AidenDrawerPin) -> Unit)? = null,
    isLoadingRecents: Boolean = false,
    coordinator: AidenRemoteCoordinator? = null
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
            usageEnabled = usageEnabled,
            recentChats = recentChats,
            onOpenRecent = onOpenRecent,
            onShowAllChats = onShowAllChats,
            onNewChat = onNewChat,
            onOpenComputersSheet = onOpenComputersSheet,
            pinnedItems = pinnedItems,
            onOpenPin = onOpenPin,
            onUnpin = onUnpin,
            isLoadingRecents = isLoadingRecents,
            coordinator = coordinator
        )
    }
}

/**
 * Calm iOS-parity sidebar content reusable in [AidenPushDrawerContainer] or [AidenDrawerSheet].
 */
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
    usageEnabled: Boolean = true,
    recentChats: List<AidenDockRecentItem> = emptyList(),
    onOpenRecent: ((AidenDockRecentItem) -> Unit)? = null,
    onShowAllChats: (() -> Unit)? = null,
    onNewChat: (() -> Unit)? = null,
    onOpenComputersSheet: (() -> Unit)? = null,
    pinnedItems: List<AidenDrawerPinRow> = emptyList(),
    onOpenPin: ((AidenDrawerPinRow) -> Unit)? = null,
    onUnpin: ((AidenDrawerPin) -> Unit)? = null,
    isLoadingRecents: Boolean = false,
    coordinator: AidenRemoteCoordinator? = null
) {
    val palette = AidenTheme.palette
    val visibleRecents = remember(recentChats) {
        AidenDockRecents.merge(recentChats, AidenDockRecents.DRAWER_LIMIT)
    }
    val offlineInstanceIds = remember(machines) {
        machines
            .filter { !it.isOnline || it.isRevoked }
            .mapTo(HashSet()) { it.instanceId }
    }
    val openComputers = onOpenComputersSheet ?: onManageComputers
    val showAllChats = onShowAllChats ?: { onSelectTab(AidenAppTabV3.CHATS) }
    val handleCompose: () -> Unit = {
        if (machines.isEmpty()) {
            onAddComputer()
        } else {
            (onNewChat ?: { onSelectTab(AidenAppTabV3.CHATS) }).invoke()
        }
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(palette.sidebar)
            .statusBarsPadding()
    ) {
        Column(modifier = Modifier.fillMaxSize()) {
            // Top navigation shortcuts (Scheduled, Usage, Computers) always pinned above scroll.
            Column(
                verticalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 20.dp, end = 16.dp, top = 16.dp, bottom = 8.dp)
            ) {
                AidenDrawerTopNavRow(
                    icon = Icons.Outlined.Schedule,
                    title = stringResource(R.string.drawer_nav_scheduled),
                    accessibilityLabel = stringResource(R.string.drawer_nav_scheduled_cd),
                    onClick = onOpenScheduled
                )
                AidenDrawerTopNavRow(
                    icon = Icons.Outlined.BarChart,
                    title = stringResource(R.string.drawer_nav_usage),
                    enabled = usageEnabled,
                    onClick = onOpenUsage
                )
                AidenDrawerTopNavRow(
                    icon = Icons.Outlined.Devices,
                    title = stringResource(R.string.drawer_section_computers),
                    onClick = openComputers
                )
            }

            // Calm scrollable middle section: Pinned, typography-led Recents, and compact Computers.
            Column(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .navigationBarsPadding()
                    .padding(bottom = 96.dp)
            ) {
                if (pinnedItems.isNotEmpty()) {
                    AidenDrawerSectionHeader(
                        title = stringResource(R.string.drawer_section_pinned),
                        topPadding = 8.dp
                    )
                    pinnedItems.forEach { item ->
                        AidenDrawerPinnedRow(
                            item = item,
                            coordinator = coordinator,
                            onOpen = {
                                if (onOpenPin != null) {
                                    onOpenPin(item)
                                } else {
                                    onSelectTab(
                                        when (item.pin.kind) {
                                            AidenDrawerPinKind.BOT -> AidenAppTabV3.BOTS
                                            AidenDrawerPinKind.WORKSPACE -> AidenAppTabV3.WORKSPACES
                                        }
                                    )
                                }
                            },
                            onUnpin = onUnpin?.let { callback -> { callback(item.pin) } }
                        )
                    }
                }

                if (visibleRecents.isNotEmpty() || isLoadingRecents || machines.isEmpty()) {
                    AidenDrawerSectionHeader(
                        title = stringResource(R.string.drawer_section_recents),
                        topPadding = if (pinnedItems.isNotEmpty()) 20.dp else 8.dp
                    )
                    if (visibleRecents.isEmpty() && isLoadingRecents) {
                        AidenSkeletonList(
                            count = 4,
                            leading = false,
                            supporting = false,
                            loadingDescription = stringResource(R.string.drawer_loading_chats),
                            modifier = Modifier.padding(horizontal = 8.dp)
                        )
                    } else if (visibleRecents.isEmpty()) {
                        Text(
                            text = stringResource(R.string.drawer_no_chats_yet),
                            style = MaterialTheme.typography.bodyMedium,
                            color = aidenSidebarSecondaryInk(palette),
                            modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp)
                        )
                    } else {
                        val offlineDetail = stringResource(R.string.drawer_machine_offline_detail)
                        visibleRecents.forEach { recent ->
                            val isOffline = !recent.isOnline || recent.instanceId in offlineInstanceIds
                            AidenDrawerRecentRow(
                                title = recent.title,
                                trailingCaption = if (isOffline) offlineDetail else null,
                                onClick = {
                                    if (onOpenRecent != null) {
                                        onOpenRecent(recent)
                                    } else {
                                        onSelectTab(AidenAppTabV3.CHATS)
                                    }
                                }
                            )
                        }
                        AidenDrawerRecentRow(
                            title = stringResource(R.string.drawer_show_all_chats),
                            isSecondary = true,
                            onClick = showAllChats
                        )
                    }
                }

                if (machines.isNotEmpty()) {
                    AidenDrawerSectionHeader(
                        title = stringResource(R.string.drawer_section_computers),
                        topPadding = if (visibleRecents.isNotEmpty() || pinnedItems.isNotEmpty() || isLoadingRecents) 20.dp else 8.dp
                    )
                    machines.forEach { machine ->
                        AidenDrawerMachineRow(
                            machine = machine,
                            onClick = { onOpenMachine(machine) }
                        )
                    }
                }
            }
        }

        // Floating bottom bar resting over a soft progressive fade into the sidebar ground.
        AidenDrawerBottomBar(
            hasMachines = machines.isNotEmpty(),
            onCompose = handleCompose,
            onSearch = onSearch,
            onSettings = onOpenSettings,
            modifier = Modifier.align(Alignment.BottomCenter)
        )
    }
}

@Composable
private fun AidenDrawerTopNavRow(
    icon: ImageVector,
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    accessibilityLabel: String? = null,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val focused by interaction.collectIsFocusedAsState()
    val shape = MaterialTheme.shapes.medium
    val contentAlpha by animateFloatAsState(
        targetValue = when {
            !enabled -> 0.4f
            pressed -> 0.55f
            else -> 1f
        },
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "drawer_top_nav_alpha"
    )
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(shape)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .clickable(
                interactionSource = interaction,
                indication = ripple(),
                enabled = enabled,
                onClickLabel = null,
                role = Role.Button,
                onClick = onClick
            )
            .graphicsLayer { alpha = contentAlpha }
            .then(
                if (accessibilityLabel != null) {
                    Modifier.semantics(mergeDescendants = true) {
                        contentDescription = accessibilityLabel
                    }
                } else {
                    Modifier
                }
            )
            .padding(horizontal = 4.dp, vertical = 10.dp)
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.width(28.dp)
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = palette.foreground,
                modifier = Modifier.size(20.dp)
            )
        }
        Text(
            text = title,
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.Medium,
            color = palette.foreground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier
                .weight(1f)
                .then(if (accessibilityLabel != null) Modifier.clearAndSetSemantics {} else Modifier)
        )
    }
}

@Composable
private fun AidenDrawerSectionHeader(
    title: String,
    topPadding: androidx.compose.ui.unit.Dp,
    modifier: Modifier = Modifier
) {
    Text(
        text = title,
        style = MaterialTheme.typography.titleSmall,
        fontWeight = FontWeight.SemiBold,
        color = AidenTheme.palette.foreground,
        modifier = modifier
            .fillMaxWidth()
            .padding(start = 24.dp, end = 20.dp, top = topPadding, bottom = 6.dp)
            .semantics { heading() }
    )
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AidenDrawerPinnedRow(
    item: AidenDrawerPinRow,
    coordinator: AidenRemoteCoordinator?,
    onOpen: () -> Unit,
    onUnpin: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    var menuExpanded by remember(item.pin) { mutableStateOf(false) }
    val shape = MaterialTheme.shapes.medium
    val offlineDetail = stringResource(R.string.drawer_machine_offline_detail)
    val needsYouCd = stringResource(R.string.drawer_pin_needs_you_cd)
    val unpinLabel = stringResource(R.string.drawer_pin_unpin)
    val description = buildList {
        add(item.name)
        if (item.needsYou) add(needsYouCd)
        if (!item.isOnline) add(offlineDetail)
    }.joinToString(", ")

    Box(modifier = modifier.fillMaxWidth()) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp)
                .heightIn(min = 48.dp)
                .clip(shape)
                .tactilePress(interaction, targetScale = 0.985f)
                .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
                .combinedClickable(
                    interactionSource = interaction,
                    indication = ripple(),
                    role = Role.Button,
                    onClick = {
                        haptics.selection()
                        onOpen()
                    },
                    onLongClick = onUnpin?.let {
                        {
                            haptics.selection()
                            menuExpanded = true
                        }
                    }
                )
                .semantics(mergeDescendants = true) {
                    contentDescription = description
                    if (onUnpin != null) {
                        customActions = listOf(
                            CustomAccessibilityAction(unpinLabel) {
                                onUnpin()
                                true
                            }
                        )
                    }
                }
                .padding(horizontal = 12.dp, vertical = 8.dp)
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(26.dp)
                    .clearAndSetSemantics {}
            ) {
                when {
                    item.pin.kind == AidenDrawerPinKind.BOT && item.botAvatar != null -> {
                        AidenBotCanonicalAvatarView(
                            avatar = item.botAvatar,
                            botId = item.pin.objectId,
                            coordinator = coordinator,
                            name = item.name,
                            size = 24.dp
                        )
                    }
                    item.pin.kind == AidenDrawerPinKind.BOT -> Icon(
                        imageVector = Icons.Outlined.SmartToy,
                        contentDescription = null,
                        tint = palette.foreground,
                        modifier = Modifier.size(20.dp)
                    )
                    else -> Icon(
                        imageVector = Icons.Outlined.Folder,
                        contentDescription = null,
                        tint = palette.foreground,
                        modifier = Modifier.size(20.dp)
                    )
                }
            }
            Text(
                text = item.name,
                style = MaterialTheme.typography.bodyLarge,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .weight(1f)
                    .clearAndSetSemantics {}
            )
            if (item.needsYou) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(palette.danger)
                        .clearAndSetSemantics {}
                )
            }
            if (!item.isOnline) {
                Text(
                    text = offlineDetail,
                    style = MaterialTheme.typography.bodySmall,
                    color = aidenSidebarSecondaryInk(palette),
                    maxLines = 1,
                    modifier = Modifier.clearAndSetSemantics {}
                )
            }
        }
        if (onUnpin != null) {
            DropdownMenu(
                expanded = menuExpanded,
                onDismissRequest = { menuExpanded = false },
                containerColor = palette.raised
            ) {
                DropdownMenuItem(
                    text = { Text(unpinLabel, color = palette.foreground) },
                    leadingIcon = {
                        Icon(Icons.Outlined.PushPin, contentDescription = null, tint = palette.foreground)
                    },
                    onClick = {
                        menuExpanded = false
                        onUnpin()
                    },
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                )
            }
        }
    }
}

@Composable
private fun AidenDrawerRecentRow(
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isSecondary: Boolean = false,
    trailingCaption: String? = null
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = MaterialTheme.shapes.medium
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp)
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
            .padding(horizontal = 12.dp, vertical = 10.dp)
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.bodyLarge,
            color = if (isSecondary) aidenSidebarSecondaryInk(palette) else palette.foreground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f)
        )
        if (!trailingCaption.isNullOrBlank()) {
            Text(
                text = trailingCaption,
                style = MaterialTheme.typography.bodySmall,
                color = aidenSidebarSecondaryInk(palette),
                maxLines = 1
            )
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
    val offlineDetail = stringResource(R.string.drawer_machine_offline_detail)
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
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp)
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
            .semantics(mergeDescendants = true) { contentDescription = description }
            .padding(horizontal = 12.dp, vertical = 8.dp)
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
                size = 28.dp,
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
                    modifier = Modifier.size(16.dp)
                )
            }
            if (machine.needsYouCount > 0) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(palette.danger)
                )
            }
            val detailColor = aidenSidebarSecondaryInk(palette)
            if (!online) {
                Text(
                    text = offlineDetail,
                    style = MaterialTheme.typography.bodySmall,
                    color = detailColor,
                    maxLines = 1
                )
            } else if (activeRunsText != null) {
                Text(
                    text = activeRunsText,
                    style = MaterialTheme.typography.bodySmall,
                    color = detailColor,
                    maxLines = 1
                )
            }
        }
    }
}

@Composable
private fun AidenDrawerBottomBar(
    hasMachines: Boolean,
    onCompose: () -> Unit,
    onSearch: () -> Unit,
    onSettings: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val composeLabel = stringResource(if (hasMachines) R.string.drawer_bar_new else R.string.drawer_bar_add)
    val composeDescription = stringResource(
        if (hasMachines) R.string.drawer_bar_new_cd else R.string.drawer_add_computer
    )
    val searchDescription = stringResource(R.string.drawer_search_cd)
    val settingsDescription = stringResource(R.string.drawer_settings)

    Column(modifier = modifier.fillMaxWidth()) {
        // Soft exponential fade so scrolled rows feather out smoothly above the floating bar.
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(24.dp)
                .exponentialVerticalScrim(palette.sidebar)
        )
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(palette.sidebar)
                .navigationBarsPadding()
                .padding(horizontal = 20.dp, vertical = 10.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                // Leading solid accent compose pill (+ New / + Add).
                val composeInteraction = remember { MutableInteractionSource() }
                val composeFocused by composeInteraction.collectIsFocusedAsState()
                Surface(
                    onClick = onCompose,
                    shape = CircleShape,
                    color = palette.accentFill.fill,
                    contentColor = palette.accentFill.content,
                    shadowElevation = 6.dp,
                    interactionSource = composeInteraction,
                    modifier = Modifier
                        .heightIn(min = 48.dp)
                        .tactilePress(composeInteraction, targetScale = 0.96f)
                        .then(
                            if (composeFocused) {
                                Modifier.border(2.dp, palette.focusRing, CircleShape)
                            } else {
                                Modifier
                            }
                        )
                        .semantics {
                            role = Role.Button
                            contentDescription = composeDescription
                        }
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier
                            .clearAndSetSemantics {}
                            .padding(horizontal = 20.dp, vertical = 12.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.Add,
                            contentDescription = null,
                            tint = palette.accentFill.content,
                            modifier = Modifier.size(18.dp)
                        )
                        Text(
                            text = composeLabel,
                            style = MaterialTheme.typography.bodyLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.accentFill.content,
                            maxLines = 1
                        )
                    }
                }

                Spacer(Modifier.weight(1f))

                // Trailing paired Search + Settings frosted/raised capsule.
                Surface(
                    shape = CircleShape,
                    color = palette.raised.copy(alpha = 0.94f),
                    contentColor = palette.foreground,
                    border = BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f)),
                    modifier = Modifier
                        .shadow(elevation = 4.dp, shape = CircleShape, clip = false)
                        .heightIn(min = 48.dp)
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.padding(horizontal = 4.dp)
                    ) {
                        AidenDrawerPairedIconButton(
                            icon = Icons.Outlined.Search,
                            contentDescription = searchDescription,
                            onClick = onSearch
                        )
                        AidenDrawerPairedIconButton(
                            icon = Icons.Outlined.Settings,
                            contentDescription = settingsDescription,
                            onClick = onSettings
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenDrawerPairedIconButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(48.dp)
            .clip(CircleShape)
            .tactilePress(interaction, targetScale = 0.92f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, CircleShape) else Modifier)
            .clickable(
                interactionSource = interaction,
                indication = ripple(bounded = true),
                enabled = true,
                onClickLabel = null,
                role = Role.Button,
                onClick = onClick
            )
            .semantics {
                role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = palette.foreground,
            modifier = Modifier.size(21.dp)
        )
    }
}

/**
 * Secondary ink over `palette.sidebar`: uses `palette.secondary` when it already meets WCAG AA
 * (4.5:1), otherwise shifts minimally toward `palette.foreground` until contrast reaches 4.5:1.
 */
internal fun aidenSidebarSecondaryInk(palette: AidenPalette): Color {
    if (AidenPalette.contrastRatio(palette.secondary, palette.sidebar) >= 4.5f) {
        return palette.secondary
    }
    for (step in 1..20) {
        val candidate = AidenPalette.mixColor(palette.secondary, palette.foreground, step / 20f)
        if (AidenPalette.contrastRatio(candidate, palette.sidebar) >= 4.5f) {
            return candidate
        }
    }
    return palette.foreground
}

/** Compatibility alias delegating to [aidenSidebarSecondaryInk]. */
internal fun aidenDrawerSecondaryInk(palette: AidenPalette): Color =
    aidenSidebarSecondaryInk(palette)
