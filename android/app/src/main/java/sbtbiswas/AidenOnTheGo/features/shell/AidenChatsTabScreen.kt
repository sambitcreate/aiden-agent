package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Archive
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotRelativeAgo
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatRenameDialog
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenInbox
import sbtbiswas.AidenOnTheGo.models.AidenInboxPlacement
import sbtbiswas.AidenOnTheGo.models.AidenInboxSection
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Instant

/** The Chats tab's three views: Home, Inbox (triage), and All (every chat, hidden computers too). */
enum class AidenChatsSegment(@param:StringRes val titleRes: Int) {
    HOME(R.string.chats_segment_home),
    INBOX(R.string.chats_segment_inbox),
    ALL(R.string.chats_segment_all)
}

/** One paired computer's chat summaries as the Chats tab last read them. */
data class AidenUnifiedChatHost(
    val label: AidenMachineLabel,
    val deviceId: String,
    val status: AidenMachineStatus = AidenMachineStatus.ONLINE,
    val chats: List<AidenChatSummary> = emptyList(),
    val workspaceNames: Map<String, String> = emptyMap(),
    val isHiddenFromInbox: Boolean = false,
    val isBlocked: Boolean = false,
    val supportsReadState: Boolean = false,
    val supportsTriage: Boolean = false,
    val botNeedsYouCount: Int = 0
) {
    val instanceId: String get() = label.instanceId
    val isOnline: Boolean get() = status == AidenMachineStatus.ONLINE
}

/** One chat on the unified Chats list, with its home machine already resolved. */
data class AidenUnifiedChatEntry(
    val id: AidenHostObjectId,
    val summary: AidenChatSummary,
    val machineLabel: AidenMachineLabel?,
    val workspaceName: String?,
    val isOnline: Boolean,
    val isHiddenFromInbox: Boolean
) {
    val title: String get() = summary.title
}

data class AidenChatsProjection(
    val entries: List<AidenUnifiedChatEntry>,
    val needsYouCount: Int,
    val machines: List<AidenMachineLabel>,
    val offlineIds: Set<String>,
    val showsMachineStrip: Boolean
) {
    companion object {
        fun make(
            hosts: List<AidenUnifiedChatHost>,
            filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
            segment: AidenChatsSegment = AidenChatsSegment.HOME,
            openChat: AidenHostObjectId? = null,
            now: Instant = Instant.now()
        ): AidenChatsProjection {
            val uniqueHosts = mutableListOf<AidenUnifiedChatHost>()
            val seenHosts = mutableSetOf<Pair<String, String>>()
            for (host in hosts) {
                if (host.isBlocked) continue
                if (!seenHosts.add(host.instanceId to host.deviceId)) continue
                uniqueHosts += host
            }
            val visibleHosts = uniqueHosts.filter { !it.isHiddenFromInbox }
            val machines = uniqueHosts
                .filter { it.status != AidenMachineStatus.REVOKED }
                .map { it.label }
            val offlineIds = uniqueHosts
                .filter { it.status != AidenMachineStatus.ONLINE }
                .mapTo(mutableSetOf()) { it.instanceId }

            var needsYouCount = 0
            for (host in visibleHosts) {
                if (!host.isOnline) continue
                val openId = openChat?.takeIf {
                    it.instanceId == host.instanceId && it.deviceId == host.deviceId
                }?.objectId
                val uniqueChats = host.chats.distinctBy { it.id }
                needsYouCount += uniqueChats.count { summary ->
                    val placement = AidenInbox.placement(
                        summary = summary,
                        isOpen = summary.id == openId,
                        now = now
                    )
                    placement.section == AidenInboxSection.NEEDS_YOU
                }
                needsYouCount += host.botNeedsYouCount.coerceAtLeast(0)
            }

            val candidateHosts = when (segment) {
                AidenChatsSegment.ALL -> uniqueHosts
                AidenChatsSegment.HOME, AidenChatsSegment.INBOX -> visibleHosts
            }.filter { filter.matches(it.instanceId) }
            val showMachineNames = filter == AidenUnifiedMachineFilter.All &&
                candidateHosts.size > 1

            val entries = mutableListOf<Pair<AidenUnifiedChatEntry, AidenInboxPlacement?>>()
            for (host in candidateHosts) {
                val openId = openChat?.takeIf {
                    it.instanceId == host.instanceId && it.deviceId == host.deviceId
                }?.objectId
                val byId = LinkedHashMap<String, AidenChatSummary>()
                for (summary in host.chats) {
                    val existing = byId[summary.id]
                    if (existing == null ||
                        summary.updatedAt.isAfter(existing.updatedAt) ||
                        (summary.updatedAt == existing.updatedAt && summary.title >= existing.title)
                    ) {
                        byId[summary.id] = summary
                    }
                }
                for (summary in byId.values) {
                    val placement = AidenInbox.placement(
                        summary = summary,
                        isOpen = summary.id == openId,
                        now = now
                    )
                    if (segment == AidenChatsSegment.INBOX && placement.section == null) continue
                    val id = AidenHostObjectId(host.instanceId, host.deviceId, summary.id)
                    val entry = AidenUnifiedChatEntry(
                        id = id,
                        summary = summary,
                        machineLabel = if (showMachineNames) host.label else null,
                        workspaceName = host.workspaceNames[summary.workspaceId],
                        isOnline = host.isOnline,
                        isHiddenFromInbox = host.isHiddenFromInbox
                    )
                    entries += entry to if (segment == AidenChatsSegment.INBOX) placement else null
                }
            }

            val sorted = when (segment) {
                AidenChatsSegment.HOME, AidenChatsSegment.ALL -> entries.sortedWith { left, right ->
                    val time = right.first.summary.updatedAt.compareTo(left.first.summary.updatedAt)
                    if (time != 0) time else left.first.id.compareTo(right.first.id)
                }
                AidenChatsSegment.INBOX -> entries.sortedWith { left, right ->
                    val leftPlacement = left.second ?: return@sortedWith left.first.id.compareTo(right.first.id)
                    val rightPlacement = right.second ?: return@sortedWith left.first.id.compareTo(right.first.id)
                    val sectionOrder = inboxSectionOrder(leftPlacement.section) - inboxSectionOrder(rightPlacement.section)
                    if (sectionOrder != 0) return@sortedWith sectionOrder
                    when (leftPlacement.section) {
                        AidenInboxSection.NEEDS_YOU -> {
                            val tier = leftPlacement.tier - rightPlacement.tier
                            if (tier != 0) return@sortedWith tier
                            val time = leftPlacement.sortAt.compareTo(rightPlacement.sortAt)
                            if (time != 0) time else left.first.id.compareTo(right.first.id)
                        }
                        AidenInboxSection.WORKING -> {
                            val time = leftPlacement.sortAt.compareTo(rightPlacement.sortAt)
                            if (time != 0) time else left.first.id.compareTo(right.first.id)
                        }
                        else -> {
                            val time = rightPlacement.sortAt.compareTo(leftPlacement.sortAt)
                            if (time != 0) time else left.first.id.compareTo(right.first.id)
                        }
                    }
                }
            }
            return AidenChatsProjection(
                entries = sorted.map { it.first },
                needsYouCount = needsYouCount,
                machines = machines,
                offlineIds = offlineIds,
                showsMachineStrip = aidenMachineStripShown(machines)
            )
        }

        private fun inboxSectionOrder(section: AidenInboxSection?): Int = when (section) {
            AidenInboxSection.NEEDS_YOU -> 0
            AidenInboxSection.WORKING -> 1
            AidenInboxSection.PINNED -> 2
            AidenInboxSection.UPDATES -> 3
            AidenInboxSection.EARLIER -> 4
            null -> 5
        }
    }
}



enum class AidenChatBadgeKind { APPROVE, REPLY, WORKING, FAILED, DONE }

enum class AidenChatBadgeTone { ACCENT, WARNING, DANGER, SUCCESS }

data class AidenChatBadge(val kind: AidenChatBadgeKind, val tone: AidenChatBadgeTone)

object AidenChatBadges {
    fun badgeFor(summary: AidenChatSummary): AidenChatBadge? {
        when (summary.displayRowState) {
            AidenChatRowState.NEEDS_APPROVAL -> return AidenChatBadge(AidenChatBadgeKind.APPROVE, AidenChatBadgeTone.WARNING)
            AidenChatRowState.NEEDS_INPUT -> return AidenChatBadge(AidenChatBadgeKind.REPLY, AidenChatBadgeTone.WARNING)
            AidenChatRowState.WORKING -> return AidenChatBadge(AidenChatBadgeKind.WORKING, AidenChatBadgeTone.ACCENT)
            AidenChatRowState.IDLE -> Unit
        }
        if (summary.unread && summary.lastRunFailed) {
            return AidenChatBadge(AidenChatBadgeKind.FAILED, AidenChatBadgeTone.DANGER)
        }
        if (summary.doneAt != null &&
            AidenInbox.holdsDone(AidenInbox.Signals.of(summary, isOpen = false))
        ) {
            return AidenChatBadge(AidenChatBadgeKind.DONE, AidenChatBadgeTone.SUCCESS)
        }
        return null
    }

    fun showsUnreadDot(summary: AidenChatSummary): Boolean =
        summary.unread && !summary.lastRunFailed
}

/** Grouped card corner shape for an individual lazy chat row at [index] of [count]. */
internal fun aidenChatsListRowShape(index: Int, count: Int): RoundedCornerShape {
    val isFirst = index == 0
    val isLast = index == count - 1
    return RoundedCornerShape(
        topStart = if (isFirst) 16.dp else 0.dp,
        topEnd = if (isFirst) 16.dp else 0.dp,
        bottomStart = if (isLast) 16.dp else 0.dp,
        bottomEnd = if (isLast) 16.dp else 0.dp
    )
}

/** The Chats tab root: Home / Inbox / All over every paired computer's chats. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenChatsTabScreen(
    hosts: List<AidenUnifiedChatHost>,
    onOpenChat: (AidenHostObjectId, AidenChatSummary) -> Unit,
    onNewChat: () -> Unit,
    onAddComputer: () -> Unit,
    modifier: Modifier = Modifier,
    onRefresh: () -> Unit = {},
    isRefreshing: Boolean = false,
    isLoading: Boolean = false,
    canNewChat: Boolean = true,
    initialSegment: AidenChatsSegment = AidenChatsSegment.HOME,
    openChat: AidenHostObjectId? = null,
    filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
    onFilterChange: ((AidenUnifiedMachineFilter) -> Unit)? = null,
    onRenameChat: (suspend (AidenHostObjectId, AidenChatSummary, String) -> Unit)? = null,
    onArchiveChat: ((AidenHostObjectId, AidenChatSummary) -> Unit)? = null,
    showSegmentRow: Boolean = true,
    onSegmentChange: ((AidenChatsSegment) -> Unit)? = null,
    contentWindowInsets: WindowInsets = WindowInsets(0, 0, 0, 0),
    showComposeButton: Boolean = true,
    bottomContentPadding: Dp = 0.dp
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val haptics = LocalAidenHaptics.current
    var localSegment by remember { mutableStateOf(initialSegment) }
    LaunchedEffect(initialSegment) { localSegment = initialSegment }
    val segment = if (onSegmentChange != null) initialSegment else localSegment
    val selectSegment: (AidenChatsSegment) -> Unit = { next ->
        if (onSegmentChange != null) onSegmentChange(next) else localSegment = next
    }
    var localFilter by remember { mutableStateOf(filter) }
    LaunchedEffect(filter) { localFilter = filter }
    val activeFilter = if (onFilterChange != null) filter else localFilter
    val selectFilter: (AidenUnifiedMachineFilter) -> Unit = { next ->
        if (onFilterChange != null) onFilterChange(next) else localFilter = next
    }
    val availableMachineIds = remember(hosts) {
        hosts.filter { !it.isBlocked && it.status != AidenMachineStatus.REVOKED }.map { it.instanceId }
    }
    LaunchedEffect(activeFilter, availableMachineIds) {
        val settled = activeFilter.settled(availableMachineIds)
        if (settled != activeFilter) selectFilter(settled)
    }

    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = Instant.now()
        }
    }

    val projection = remember(hosts, activeFilter, segment, openChat, now) {
        AidenChatsProjection.make(
            hosts = hosts,
            filter = activeFilter,
            segment = segment,
            openChat = openChat,
            now = now
        )
    }
    var renaming by remember { mutableStateOf<AidenUnifiedChatEntry?>(null) }
    val newChatEnabled = canNewChat && hosts.any { !it.isBlocked }

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        contentWindowInsets = contentWindowInsets
    ) { padding ->
        PullToRefreshBox(
            isRefreshing = isRefreshing,
            onRefresh = onRefresh,
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            LazyColumn(
                modifier = Modifier
                    .fillMaxSize()
                    .aidenReadableWidth(),
                contentPadding = PaddingValues(top = 4.dp, bottom = 32.dp + bottomContentPadding),
                verticalArrangement = Arrangement.Top
            ) {
                item(key = "chats-header") {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 14.dp)
                    ) {
                        Text(
                            text = stringResource(R.string.chats_title),
                            style = MaterialTheme.typography.headlineLarge,
                            fontWeight = FontWeight.Bold,
                            color = palette.foreground,
                            modifier = Modifier
                                .weight(1f)
                                .semantics { heading() }
                        )
                        if (showComposeButton) {
                            val interaction = remember { MutableInteractionSource() }
                            val focused by interaction.collectIsFocusedAsState()
                            val newChatCd = stringResource(R.string.unified_new_chat)
                            val ink = if (newChatEnabled) palette.foreground else palette.secondary.copy(alpha = 0.4f)
                            val buttonBorder = if (focused) {
                                BorderStroke(2.dp, palette.focusRing)
                            } else {
                                BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
                            }
                            Surface(
                                onClick = {
                                    haptics.selection()
                                    onNewChat()
                                },
                                enabled = newChatEnabled,
                                shape = CircleShape,
                                color = palette.raised,
                                contentColor = ink,
                                border = buttonBorder,
                                interactionSource = interaction,
                                modifier = Modifier
                                    .size(48.dp)
                                    .tactilePress(interaction, targetScale = 0.92f)
                                    .semantics {
                                        role = Role.Button
                                        contentDescription = newChatCd
                                    }
                            ) {
                                Box(contentAlignment = Alignment.Center) {
                                    Icon(
                                        imageVector = Icons.Outlined.Edit,
                                        contentDescription = null,
                                        tint = ink,
                                        modifier = Modifier.size(21.dp)
                                    )
                                }
                            }
                        }
                    }
                }
                if (showSegmentRow) {
                    item(key = "chats-segments") {
                        AidenChatsSegmentRow(
                            selected = segment,
                            needsYouCount = projection.needsYouCount,
                            onSelect = selectSegment,
                            modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 10.dp)
                        )
                    }
                }
                if (projection.showsMachineStrip) {
                    item(key = "chats-machine-strip") {
                        Box(modifier = Modifier.padding(bottom = 10.dp)) {
                            AidenUnifiedMachineStrip(
                                labels = projection.machines,
                                offlineIds = projection.offlineIds,
                                filter = activeFilter,
                                onFilterChange = selectFilter
                            )
                        }
                    }
                }
                when {
                    isLoading && projection.entries.isEmpty() -> item(key = "loading") {
                        AidenSkeletonList(
                            count = 5,
                            loadingDescription = stringResource(R.string.chats_loading)
                        )
                    }
                    projection.entries.isEmpty() -> item(key = "empty") {
                        if (hosts.none { !it.isBlocked }) {
                            AidenEmptyState(
                                icon = Icons.Outlined.Forum,
                                title = stringResource(R.string.chats_no_computers_title),
                                body = stringResource(R.string.chats_no_computers_body),
                                action = {
                                    AidenPrimaryButton(
                                        text = stringResource(R.string.machines_add_computer),
                                        onClick = onAddComputer,
                                        leadingIcon = Icons.Outlined.Add
                                    )
                                }
                            )
                        } else if (segment == AidenChatsSegment.INBOX) {
                            AidenEmptyState(
                                icon = Icons.Outlined.Forum,
                                title = stringResource(R.string.chats_inbox_empty_title),
                                body = stringResource(R.string.chats_inbox_empty_body)
                            )
                        } else {
                            AidenEmptyState(
                                icon = Icons.Outlined.Forum,
                                title = stringResource(R.string.chats_empty_title),
                                body = stringResource(R.string.chats_empty_body)
                            )
                        }
                    }
                    else -> itemsIndexed(
                        items = projection.entries,
                        key = { _, entry -> "${entry.id.instanceId}\u001f${entry.id.deviceId}\u001f${entry.id.objectId}" }
                    ) { index, entry ->
                        val shape = aidenChatsListRowShape(index, projection.entries.size)
                        Surface(
                            shape = shape,
                            color = palette.raised,
                            border = if (palette.raised == palette.canvas) {
                                BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
                            } else {
                                null
                            },
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp)
                                .then(if (!reduceMotion) Modifier.animateItem() else Modifier)
                        ) {
                            Column(modifier = Modifier.fillMaxWidth()) {
                                if (index > 0) {
                                    HorizontalDivider(
                                        color = MaterialTheme.colorScheme.outlineVariant,
                                        modifier = Modifier.padding(horizontal = 16.dp)
                                    )
                                }
                                AidenChatCard(
                                    entry = entry,
                                    now = now,
                                    onOpen = { onOpenChat(entry.id, entry.summary) },
                                    canRename = onRenameChat != null,
                                    canArchive = onArchiveChat != null,
                                    onRename = { renaming = entry },
                                    onArchive = { onArchiveChat?.invoke(entry.id, entry.summary) }
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    renaming?.let { entry ->
        val rename = onRenameChat
        if (rename != null) {
            AidenChatRenameDialog(
                currentTitle = entry.title,
                onDismissRequest = { renaming = null },
                onRename = { title -> rename(entry.id, entry.summary, title) }
            )
        }
    }
}

@Composable
private fun AidenChatsSegmentRow(
    selected: AidenChatsSegment,
    needsYouCount: Int,
    onSelect: (AidenChatsSegment) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val haptics = LocalAidenHaptics.current
    val inboxDescription = if (needsYouCount > 0) {
        pluralStringResource(R.plurals.chats_inbox_needs_you_cd, needsYouCount, needsYouCount)
    } else {
        stringResource(R.string.chats_segment_inbox)
    }
    Surface(
        shape = RoundedCornerShape(24.dp),
        color = palette.sidebar,
        modifier = modifier.fillMaxWidth()
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(IntrinsicSize.Min)
                .padding(4.dp)
                .selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            AidenChatsSegment.entries.forEach { option ->
                val isSelected = option == selected
                val fill by animateColorAsState(
                    targetValue = if (isSelected) palette.accentFill.fill else Color.Transparent,
                    animationSpec = AidenMotion.nonSpatial(reduceMotion),
                    label = "chats_segment_fill"
                )
                val ink by animateColorAsState(
                    targetValue = if (isSelected) palette.accentFill.content else palette.foreground,
                    animationSpec = AidenMotion.nonSpatial(reduceMotion),
                    label = "chats_segment_ink"
                )
                val interaction = remember { MutableInteractionSource() }
                val focused by interaction.collectIsFocusedAsState()
                Surface(
                    shape = CircleShape,
                    color = fill,
                    contentColor = ink,
                    border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .tactilePress(interaction, targetScale = 0.97f)
                        .clip(CircleShape)
                        .selectable(
                            selected = isSelected,
                            role = Role.Tab,
                            interactionSource = interaction,
                            indication = ripple(),
                            onClick = {
                                if (!isSelected) {
                                    haptics.selection()
                                    onSelect(option)
                                }
                            }
                        )
                        .semantics {
                            this.selected = isSelected
                            if (option == AidenChatsSegment.INBOX) contentDescription = inboxDescription
                        }
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center,
                        modifier = Modifier
                            .then(if (option == AidenChatsSegment.INBOX) Modifier.clearAndSetSemantics {} else Modifier)
                            .padding(horizontal = 8.dp, vertical = 9.dp)
                    ) {
                        Text(
                            text = stringResource(option.titleRes),
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                            color = ink,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        if (option == AidenChatsSegment.INBOX && needsYouCount > 0) {
                            Spacer(Modifier.width(6.dp))
                            val countLabel = if (needsYouCount > 99) {
                                stringResource(R.string.dock_badge_overflow)
                            } else {
                                needsYouCount.toString()
                            }
                            Surface(
                                shape = CircleShape,
                                color = palette.dangerFill.fill,
                                contentColor = palette.dangerFill.content
                            ) {
                                Text(
                                    text = countLabel,
                                    style = MaterialTheme.typography.labelSmall,
                                    fontWeight = FontWeight.SemiBold,
                                    color = palette.dangerFill.content,
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp)
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AidenChatCard(
    entry: AidenUnifiedChatEntry,
    now: Instant,
    onOpen: () -> Unit,
    canRename: Boolean,
    canArchive: Boolean,
    onRename: () -> Unit,
    onArchive: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var menuOpen by remember { mutableStateOf(false) }
    val badge = remember(entry.summary) { AidenChatBadges.badgeFor(entry.summary) }
    val showsUnread = remember(entry.summary) { AidenChatBadges.showsUnreadDot(entry.summary) }
    val interaction = remember { MutableInteractionSource() }
    val moreLabel = stringResource(R.string.chats_more_options, entry.title)
    val renameLabel = stringResource(R.string.action_rename)
    val archiveLabel = stringResource(R.string.chats_archive_chat)
    val separator = stringResource(R.string.unified_detail_separator)
    val relativeTime = aidenBotRelativeAgo(
        from = entry.summary.updatedAt,
        now = now,
        justNow = stringResource(R.string.bots_age_just_now),
        minutesAgoFormat = stringResource(R.string.bots_age_minutes),
        hoursAgoFormat = stringResource(R.string.bots_age_hours),
        daysAgoFormat = stringResource(R.string.bots_age_days)
    )
    val accessibilityActions = buildList {
        if (canRename) add(CustomAccessibilityAction(renameLabel) { onRename(); true })
        if (canArchive) add(CustomAccessibilityAction(archiveLabel) { onArchive(); true })
    }
    Box(modifier = Modifier.fillMaxWidth()) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 56.dp)
                .combinedClickable(
                    interactionSource = interaction,
                    indication = ripple(),
                    role = Role.Button,
                    onClick = {
                        haptics.selection()
                        onOpen()
                    },
                    onLongClickLabel = moreLabel,
                    onLongClick = if (canRename || canArchive) {
                        {
                            haptics.selection()
                            menuOpen = true
                        }
                    } else {
                        null
                    }
                )
                .semantics {
                    if (accessibilityActions.isNotEmpty()) {
                        customActions = accessibilityActions
                    }
                }
                .padding(horizontal = 16.dp, vertical = 12.dp)
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(3.dp)
            ) {
                Text(
                    text = entry.title,
                    style = MaterialTheme.typography.bodyLarge,
                    fontWeight = if (showsUnread) FontWeight.SemiBold else FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                if (entry.machineLabel != null || entry.workspaceName != null || !entry.isOnline) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        val machine = entry.machineLabel
                        if (machine != null) {
                            AidenMachineIcon(
                                kind = machine.kind,
                                finish = machine.finish,
                                size = 16.dp,
                                contentDescription = null,
                                modifier = Modifier.clearAndSetSemantics { }
                            )
                            Text(
                                text = machine.name,
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false)
                            )
                            if (entry.workspaceName != null || !entry.isOnline) {
                                Text(
                                    text = separator,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary
                                )
                            }
                        }
                        if (entry.workspaceName != null) {
                            Text(
                                text = entry.workspaceName,
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false)
                            )
                            if (!entry.isOnline) {
                                Text(
                                    text = separator,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.secondary
                                )
                            }
                        }
                        if (!entry.isOnline) {
                            Text(
                                text = stringResource(R.string.chats_offline),
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.secondary,
                                maxLines = 1
                            )
                        }
                    }
                }
            }
            Column(
                horizontalAlignment = Alignment.End,
                verticalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    if (showsUnread) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .background(palette.accent, CircleShape)
                        )
                    }
                    if (badge != null) {
                        AidenUnifiedChatStatusBadge(badge)
                    }
                }
                Text(
                    text = relativeTime,
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary,
                    maxLines = 1
                )
            }
        }
        DropdownMenu(
            expanded = menuOpen,
            onDismissRequest = { menuOpen = false },
            containerColor = palette.raised
        ) {
            if (canRename) {
                DropdownMenuItem(
                    text = { Text(renameLabel) },
                    leadingIcon = { Icon(Icons.Filled.Edit, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onRename()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
            if (canArchive) {
                DropdownMenuItem(
                    text = { Text(archiveLabel) },
                    leadingIcon = { Icon(Icons.Outlined.Archive, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onArchive()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenUnifiedChatStatusBadge(badge: AidenChatBadge) {
    val palette = AidenTheme.palette
    val fillColor: Color
    val textColor: Color
    when (badge.tone) {
        AidenChatBadgeTone.ACCENT -> {
            fillColor = palette.accent
            textColor = palette.accentText
        }
        AidenChatBadgeTone.WARNING -> {
            fillColor = palette.warning
            textColor = palette.warningText
        }
        AidenChatBadgeTone.DANGER -> {
            fillColor = palette.danger
            textColor = palette.dangerText
        }
        AidenChatBadgeTone.SUCCESS -> {
            fillColor = palette.success
            textColor = palette.successText
        }
    }
    val labelRes = when (badge.kind) {
        AidenChatBadgeKind.APPROVE -> R.string.chats_badge_approve
        AidenChatBadgeKind.REPLY -> R.string.chats_badge_reply
        AidenChatBadgeKind.WORKING -> R.string.chats_badge_working
        AidenChatBadgeKind.FAILED -> R.string.chats_badge_failed
        AidenChatBadgeKind.DONE -> R.string.chats_badge_done
    }
    Surface(
        shape = CircleShape,
        color = fillColor.copy(alpha = 0.12f)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp)
        ) {
            when (badge.kind) {
                AidenChatBadgeKind.WORKING -> AidenWorkingIndicator(
                    color = textColor,
                    size = 12.dp,
                    contentDescription = null
                )
                AidenChatBadgeKind.DONE -> Icon(
                    Icons.Filled.Check,
                    contentDescription = null,
                    tint = textColor,
                    modifier = Modifier.size(12.dp)
                )
                AidenChatBadgeKind.FAILED -> Icon(
                    Icons.Outlined.ErrorOutline,
                    contentDescription = null,
                    tint = textColor,
                    modifier = Modifier.size(13.dp)
                )
                AidenChatBadgeKind.APPROVE, AidenChatBadgeKind.REPLY -> Unit
            }
            Text(
                text = stringResource(labelRes),
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = textColor,
                maxLines = 1
            )
        }
    }
}
