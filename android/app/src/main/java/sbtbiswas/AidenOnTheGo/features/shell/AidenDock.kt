package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
import androidx.compose.material.icons.outlined.ChatBubbleOutline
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
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenNavIconGlyph
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/** The dock tab's localized title, shared with the drawer's primary navigation rows. */
@StringRes
internal fun aidenTabTitleRes(tab: AidenAppTabV3): Int = when (tab) {
    AidenAppTabV3.CHATS -> R.string.dock_tab_chats
    AidenAppTabV3.BOTS -> R.string.dock_tab_bots
    AidenAppTabV3.WORKSPACES -> R.string.dock_tab_workspaces
    AidenAppTabV3.INBOX -> R.string.dock_tab_inbox
}

/** The Chats tab carries the Inbox glyph, matching iOS v3's three bar tabs. */
internal fun aidenDockNavIcon(tab: AidenAppTabV3): AidenNavIcon = when (tab) {
    AidenAppTabV3.CHATS, AidenAppTabV3.INBOX -> AidenNavIcon.INBOX
    AidenAppTabV3.BOTS -> AidenNavIcon.BOTS
    AidenAppTabV3.WORKSPACES -> AidenNavIcon.WORKSPACES
}

/** Numeric badge text shared by the dock, drawer and recents popover. */
@Composable
internal fun aidenBadgeCountLabel(count: Int): String {
    val safe = count.coerceAtLeast(0)
    return if (safe > 99) stringResource(R.string.dock_badge_overflow) else safe.toString()
}

/** Tabs whose long-press opens the dock's recents popover: Chats, Bots and Workspaces on iOS. */
internal fun aidenDockSupportsRecents(tab: AidenAppTabV3): Boolean = when (tab) {
    AidenAppTabV3.CHATS, AidenAppTabV3.BOTS, AidenAppTabV3.WORKSPACES -> true
    AidenAppTabV3.INBOX -> false
}

/**
 * The compact-width floating dock: a frosted, translucent pill holding the
 * three bar tabs (Chats, Bots, Workspaces) with a neutral active pill behind
 * the chosen slot, plus the separated circular Search and New-Work quick
 * actions beside it.
 *
 * A tap on another tab switches to it and plays the dock's selection haptic;
 * a tap on the chosen tab selects it again (the shell returns it to its root).
 * A long-press on Chats, Bots or Workspaces opens [AidenDockRecentsPopover] with
 * recent destinations across every connected Mac. The active pill animates unless
 * Reduce Motion is on, and every tab and action keeps a 48dp touch target.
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
    onNewChatFooter: (() -> Unit)? = null
) {
    val haptics = LocalAidenHaptics.current
    var recentsTab by remember { mutableStateOf<AidenAppTabV3?>(null) }
    val selectedBarTab = selection.barTab

    Box(
        modifier = modifier
            .fillMaxWidth()
            .navigationBarsPadding()
            .padding(horizontal = 14.dp, vertical = 8.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            AidenDockCapsule(
                selection = selection,
                needsYouCount = needsYouCount,
                onSelect = { tab ->
                    recentsTab = null
                    if (tab.barTab != selectedBarTab) haptics.selection()
                    onSelect(tab)
                },
                onLongPress = { tab ->
                    if (aidenDockSupportsRecents(tab)) {
                        recentsTab = tab
                    }
                },
                modifier = Modifier.weight(1f)
            )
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
    }

    val openTab = recentsTab
    if (openTab != null) {
        AidenDockRecentsPopover(
            tab = openTab,
            recents = AidenDockRecents.forTab(openTab, recents),
            onOpen = { item ->
                recentsTab = null
                onOpenRecent(item)
            },
            onDismiss = { recentsTab = null },
            onNewChat = onNewChatFooter?.let { footer ->
                {
                    recentsTab = null
                    footer()
                }
            }
        )
    }
}

@Composable
private fun AidenDockCapsule(
    selection: AidenAppTabV3,
    needsYouCount: Int,
    onSelect: (AidenAppTabV3) -> Unit,
    onLongPress: (AidenAppTabV3) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val shape = RoundedCornerShape(28.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier
            .heightIn(min = 64.dp)
            .shadow(elevation = 10.dp, shape = shape, clip = false)
            .clip(shape)
            .background(palette.raised.copy(alpha = 0.92f))
            .border(width = 1.dp, color = palette.foreground.copy(alpha = 0.08f), shape = shape)
            .selectableGroup()
            .padding(horizontal = 6.dp, vertical = 6.dp)
    ) {
        AidenAppTabV3.barTabs.forEach { tab ->
            AidenDockTab(
                tab = tab,
                selected = tab == selection.barTab,
                needsYouCount = if (tab == AidenAppTabV3.CHATS) needsYouCount else 0,
                onClick = { onSelect(tab) },
                onLongClick = if (aidenDockSupportsRecents(tab)) {
                    { onLongPress(tab) }
                } else {
                    null
                },
                modifier = Modifier.weight(1f)
            )
        }
    }
}

@Composable
private fun AidenDockTab(
    tab: AidenAppTabV3,
    selected: Boolean,
    needsYouCount: Int,
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(22.dp)
    val pillColor by animateColorAsState(
        targetValue = if (selected) palette.foreground.copy(alpha = 0.09f) else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "dock_pill_${tab.name}"
    )
    val indicatorScale by animateFloatAsState(
        targetValue = if (selected) 1f else 0.94f,
        animationSpec = AidenMotion.snappy(reduceMotion),
        label = "dock_indicator_${tab.name}"
    )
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
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = modifier
            .heightIn(min = 52.dp)
            .clip(shape)
            .background(pillColor)
            .tactilePress(interaction, targetScale = 0.94f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .combinedClickable(
                interactionSource = interaction,
                indication = ripple(),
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
            .padding(horizontal = 2.dp, vertical = 7.dp)
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
            modifier = Modifier
                .fillMaxWidth()
                .clearAndSetSemantics {}
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.graphicsLayer {
                    scaleX = indicatorScale
                    scaleY = indicatorScale
                }
            ) {
                AidenNavIconGlyph(
                    icon = aidenDockNavIcon(tab),
                    selected = selected,
                    tint = if (selected) palette.foreground else palette.secondary,
                    modifier = Modifier.size(24.dp)
                )
                if (tab == AidenAppTabV3.CHATS && count > 0) {
                    AidenDockCountBadge(
                        count = count,
                        announceCount = false,
                        modifier = Modifier
                            .align(Alignment.TopEnd)
                            .offset(x = 10.dp, y = (-6).dp)
                    )
                }
            }
            Spacer(Modifier.height(2.dp))
            Text(
                text = title,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                color = if (selected) palette.foreground else palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center,
                modifier = Modifier.fillMaxWidth()
            )
        }
    }
}

@Composable
private fun AidenDockCountBadge(
    count: Int,
    modifier: Modifier = Modifier,
    announceCount: Boolean = true
) {
    val palette = AidenTheme.palette
    val safe = count.coerceAtLeast(0)
    val label = aidenBadgeCountLabel(safe)
    val description = pluralStringResource(R.plurals.dock_chats_need_you, safe, safe)
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .heightIn(min = 16.dp)
            .widthIn(min = 16.dp)
            .clip(CircleShape)
            .background(palette.dangerFill.fill)
            .then(
                if (announceCount) {
                    Modifier.clearAndSetSemantics { contentDescription = description }
                } else {
                    Modifier.clearAndSetSemantics {}
                }
            )
            .padding(horizontal = 4.dp, vertical = 1.dp)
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
    val actionSize = if (emphasized) 54.dp else 48.dp
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(actionSize)
            .shadow(elevation = 8.dp, shape = shape, clip = false)
            .clip(shape)
            .background(fill)
            .then(
                when {
                    focused -> Modifier.border(2.dp, palette.focusRing, shape)
                    emphasized -> Modifier
                    else -> Modifier.border(
                        width = 1.dp,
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
 * The dock's recents popover: a scrim over the page and a card above the dock
 * on the tab's side of the screen, listing up to four recent connections across
 * connected Macs with the tab's own new-chat action below a hairline. Tapping
 * outside, pressing Back or choosing a row dismisses it.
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
    val newChatLabel = stringResource(R.string.dock_recents_new_chat)
    val backdropInteraction = remember { MutableInteractionSource() }
    val alignment = if (tab == AidenAppTabV3.WORKSPACES) Alignment.BottomEnd else Alignment.BottomStart
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false)
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(palette.scrim)
                .clickable(
                    interactionSource = backdropInteraction,
                    indication = ripple(),
                    enabled = true,
                    onClickLabel = null,
                    role = Role.Button,
                    onClick = onDismiss
                )
                .semantics {
                    role = Role.Button
                    contentDescription = closeDescription
                }
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .navigationBarsPadding()
                    .padding(start = 14.dp, end = 14.dp, top = 12.dp, bottom = 88.dp),
                contentAlignment = alignment
            ) {
                Surface(
                    modifier = modifier
                        .fillMaxWidth()
                        .widthIn(max = 340.dp)
                        .pointerInput(Unit) {
                            detectTapGestures { }
                        }
                        .semantics { paneTitle = title },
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
                                    onClick = { onOpen(item) }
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
                                        onClick = onNewChat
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
            .padding(horizontal = 16.dp, vertical = 9.dp)
    ) {
        Icon(
            imageVector = if (item.isBot) Icons.Outlined.SmartToy else Icons.Outlined.ChatBubbleOutline,
            contentDescription = null,
            tint = palette.foreground,
            modifier = Modifier.size(20.dp)
        )
        Column(modifier = Modifier.weight(1f)) {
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
                modifier = Modifier.widthIn(max = 96.dp)
            )
        }
    }
}
