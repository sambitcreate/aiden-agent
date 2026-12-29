package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Layers
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCard
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxQuestionReply
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxTimeText
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpEnding
import sbtbiswas.AidenOnTheGo.models.AidenInbox
import sbtbiswas.AidenOnTheGo.models.AidenInboxDuration
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxRowState
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSectionKind
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import java.time.Instant
import java.time.ZoneId
import java.util.Locale

private enum class UnifiedRowTone { WARNING, DANGER, WORKING, PLAIN }

private data class UnifiedRowStatus(
    val label: String?,
    val wait: String?,
    val tone: UnifiedRowTone
)

/**
 * The Unified Inbox across every paired computer: segment pills over Needs you,
 * Running, Recent and Done, a prominent Catch Up pill, inline approval and
 * question cards, and machine attribution whenever more than one computer is
 * connected.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenInboxTabScreen(
    store: AidenUnifiedInboxStore,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    modifier: Modifier = Modifier,
    contentPadding: PaddingValues = PaddingValues(),
    onOpenMachines: (() -> Unit)? = null,
    onAddComputer: (() -> Unit)? = null,
    onCatchUp: (() -> Unit)? = null,
    onCatchUpFinishedDone: (() -> Unit)? = null,
    onSelectMachine: (String?) -> Unit = {},
    isRefreshing: Boolean = false,
    onRefresh: (() -> Unit)? = null,
    now: Instant = Instant.now()
) {
    val state by store.state.collectAsStateWithLifecycle()
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val startCatchUp: () -> Unit = {
        haptics.selection()
        if (onCatchUp != null) {
            onCatchUp()
        } else {
            val first = store.startCatchUp()
            if (first != null) onOpenEntry(first)
        }
    }
    Column(
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
            .padding(contentPadding)
            .testTag("unified_inbox_screen")
    ) {
        UnifiedInboxHeader(
            state = state,
            onSelectSegment = { segment ->
                haptics.selection()
                store.setSegment(segment)
            },
            onCatchUp = startCatchUp,
            onOpenMachines = onOpenMachines,
            onSelectMachine = onSelectMachine
        )
        val ending = state.catchUpEnding
        if (ending != null && state.catchUpQueue == null) {
            AidenCatchUpFinishedScreen(
                ending = ending,
                onDone = {
                    store.dismissCatchUpEnding()
                    onCatchUpFinishedDone?.invoke()
                },
                modifier = Modifier.fillMaxSize()
            )
        } else {
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = { onRefresh?.invoke() },
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
            ) {
                UnifiedInboxFeed(
                    state = state,
                    onOpenEntry = onOpenEntry,
                    onApprovalChoice = { entry, choice -> store.answerApproval(entry, choice) },
                    onQuestionReply = { entry, reply -> store.answerQuestion(entry, reply) },
                    onAddComputer = onAddComputer,
                    now = now,
                    modifier = Modifier.fillMaxSize()
                )
            }
        }
    }
}

@Composable
private fun UnifiedInboxHeader(
    state: AidenUnifiedInboxState,
    onSelectSegment: (AidenInboxSegment) -> Unit,
    onCatchUp: () -> Unit,
    onOpenMachines: (() -> Unit)?,
    onSelectMachine: (String?) -> Unit
) {
    val palette = AidenTheme.palette
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .aidenReadableWidth()
            .padding(top = 8.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
        ) {
            Text(
                text = stringResource(R.string.inbox_title),
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1,
                modifier = Modifier.weight(1f)
            )
            if (state.machineCount > 1) {
                val countText = pluralStringResource(
                    R.plurals.unified_inbox_machines_count,
                    state.machineCount,
                    state.machineCount
                )
                if (onOpenMachines != null) {
                    Surface(
                        onClick = onOpenMachines,
                        shape = CircleShape,
                        color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        contentColor = palette.foreground,
                        modifier = Modifier
                            .heightIn(min = AidenUi.MinimumTouchTarget)
                            .clearAndSetSemantics {
                                contentDescription = countText
                                role = Role.Button
                                onClick {
                                    onOpenMachines()
                                    true
                                }
                            }
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            modifier = Modifier.padding(horizontal = 10.dp)
                        ) {
                            Icon(
                                Icons.Outlined.Devices,
                                contentDescription = null,
                                tint = palette.secondary,
                                modifier = Modifier.size(15.dp)
                            )
                            Text(
                                text = countText,
                                style = MaterialTheme.typography.labelMedium,
                                color = palette.foreground,
                                maxLines = 1
                            )
                        }
                    }
                } else {
                    Text(
                        text = countText,
                        style = MaterialTheme.typography.labelMedium,
                        color = palette.secondary,
                        maxLines = 1
                    )
                }
            }
            if (state.showsCatchUp) {
                Spacer(Modifier.width(8.dp))
                val count = state.needsYouCount
                val countText = pluralStringResource(
                    R.plurals.unified_inbox_catch_up_count,
                    count,
                    count
                )
                val description = stringResource(R.string.unified_inbox_catch_up_cd, countText)
                Surface(
                    onClick = onCatchUp,
                    shape = CircleShape,
                    color = palette.accentFill.fill,
                    contentColor = palette.accentFill.content,
                    modifier = Modifier
                        .heightIn(min = AidenUi.MinimumTouchTarget)
                        .testTag("unified_inbox_catch_up")
                        .clearAndSetSemantics {
                            contentDescription = description
                            role = Role.Button
                            onClick {
                                onCatchUp()
                                true
                            }
                        }
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)
                    ) {
                        Icon(
                            Icons.Default.Bolt,
                            contentDescription = null,
                            tint = palette.accentFill.content,
                            modifier = Modifier.size(17.dp)
                        )
                        Text(
                            text = stringResource(R.string.unified_inbox_catch_up),
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.accentFill.content,
                            maxLines = 1
                        )
                    }
                }
            }
        }
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = AidenUi.ScreenGutter, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            AidenInboxSegment.entries.forEach { segment ->
                val selected = state.segment == segment
                val label = when (segment) {
                    AidenInboxSegment.NEEDS_YOU -> if (state.needsYouCount > 0) {
                        stringResource(R.string.unified_inbox_segment_needs_you_count, state.needsYouCount)
                    } else {
                        stringResource(R.string.inbox_section_needs_you)
                    }
                    AidenInboxSegment.RUNNING -> stringResource(R.string.unified_inbox_segment_running)
                    AidenInboxSegment.RECENT -> stringResource(R.string.unified_inbox_segment_recent)
                    AidenInboxSegment.DONE -> stringResource(R.string.unified_inbox_segment_done)
                }
                UnifiedInboxSegmentPill(
                    label = label,
                    selected = selected,
                    onClick = { onSelectSegment(segment) },
                    modifier = Modifier.testTag("unified_inbox_segment_${segment.name.lowercase()}")
                )
            }
        }
        if (state.machineCount > 1) {
            val machines = remember(state.hosts) {
                val seen = HashSet<String>()
                val labels = mutableListOf<AidenMachineLabel>()
                for (host in state.hosts) {
                    if (host.isBlocked || !seen.add(host.instanceId)) continue
                    labels += AidenMachineLabel(
                        instanceId = host.instanceId,
                        name = host.machineName,
                        kind = AidenMachineKind.inferredFromDisplayName(host.machineName),
                        finish = AidenMachineFinish.assignmentOrder[
                            Math.floorMod(labels.size, AidenMachineFinish.assignmentOrder.size)
                        ]
                    )
                }
                labels
            }
            if (machines.size > 1) {
                val offlineIds = remember(state.hosts) {
                    state.hosts
                        .filter { !it.isBlocked && !it.isOnline }
                        .mapTo(HashSet()) { it.instanceId }
                }
                val filter = state.selectedMachineId
                    ?.let(AidenUnifiedMachineFilter::Machine)
                    ?: AidenUnifiedMachineFilter.All
                AidenUnifiedMachineStrip(
                    labels = machines,
                    offlineIds = offlineIds,
                    filter = filter,
                    onFilterChange = { next -> onSelectMachine(next.machineId) },
                    modifier = Modifier.padding(bottom = 4.dp)
                )
            }
        }
    }
}

@Composable
private fun UnifiedInboxSegmentPill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val fill = if (selected) palette.accentFill.fill else palette.raised
    val ink = if (selected) palette.accentFill.content else palette.foreground
    val interaction = remember { MutableInteractionSource() }
    Surface(
        shape = RoundedCornerShape(50),
        color = fill,
        contentColor = ink,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .selectable(
                selected = selected,
                role = Role.Tab,
                interactionSource = interaction,
                indication = ripple(),
                onClick = onClick
            )
            .semantics { this.selected = selected }
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                color = ink,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun UnifiedInboxFeed(
    state: AidenUnifiedInboxState,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onApprovalChoice: (AidenUnifiedInboxEntry, AidenInboxApprovalChoice) -> Unit,
    onQuestionReply: (AidenUnifiedInboxEntry, AidenInboxQuestionReply) -> Unit,
    onAddComputer: (() -> Unit)?,
    now: Instant,
    modifier: Modifier = Modifier
) {
    LazyColumn(
        modifier = modifier.aidenReadableWidth(),
        contentPadding = PaddingValues(bottom = 24.dp)
    ) {
        if (state.entries.isEmpty()) {
            item(key = "unified_inbox_empty") {
                UnifiedInboxEmptyState(state = state, onAddComputer = onAddComputer)
            }
        } else {
            state.sections.forEach { section ->
                item(key = "unified_inbox_header_${section.kind.name}") {
                    UnifiedInboxSectionHeader(section.kind, section.entries.size)
                }
                var index = 0
                val rows = section.entries
                while (index < rows.size) {
                    val entry = rows[index]
                    val prompt = state.promptFor(entry)
                    if (prompt != null) {
                        item(key = "unified_inbox_prompt_${entry.key}") {
                            UnifiedInboxPromptItem(
                                entry = entry,
                                prompt = prompt,
                                failure = state.promptFailureFor(entry),
                                now = now,
                                onOpenEntry = onOpenEntry,
                                onApprovalChoice = onApprovalChoice,
                                onQuestionReply = onQuestionReply
                            )
                        }
                        index += 1
                    } else {
                        val group = ArrayList<AidenUnifiedInboxEntry>()
                        while (index < rows.size && state.promptFor(rows[index]) == null) {
                            group += rows[index]
                            index += 1
                        }
                        if (group.isNotEmpty()) {
                            item(key = "unified_inbox_card_${section.kind.name}_${group.first().key}") {
                                UnifiedInboxRowCard(
                                    entries = group,
                                    now = now,
                                    onOpenEntry = onOpenEntry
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
private fun UnifiedInboxEmptyState(
    state: AidenUnifiedInboxState,
    onAddComputer: (() -> Unit)?
) {
    val haptics = LocalAidenHaptics.current
    if (state.hosts.isEmpty()) {
        val action: (@Composable () -> Unit)? = onAddComputer?.let { add ->
            {
                AidenPrimaryButton(
                    text = stringResource(R.string.unified_inbox_add_computer),
                    onClick = {
                        haptics.selection()
                        add()
                    }
                )
            }
        }
        AidenEmptyState(
            icon = Icons.Outlined.Devices,
            title = stringResource(R.string.unified_inbox_empty_no_computers_title),
            body = stringResource(R.string.unified_inbox_empty_no_computers_body),
            action = action
        )
        return
    }
    val title: Int
    val body: Int
    when (state.segment) {
        AidenInboxSegment.NEEDS_YOU -> {
            title = R.string.unified_inbox_empty_needs_you_title
            body = R.string.unified_inbox_empty_needs_you_body
        }
        AidenInboxSegment.RUNNING -> {
            title = R.string.unified_inbox_empty_running_title
            body = R.string.unified_inbox_empty_running_body
        }
        AidenInboxSegment.RECENT -> {
            title = R.string.unified_inbox_empty_recent_title
            body = R.string.unified_inbox_empty_recent_body
        }
        AidenInboxSegment.DONE -> {
            title = R.string.unified_inbox_empty_done_title
            body = R.string.unified_inbox_empty_done_body
        }
    }
    val icon = if (state.segment == AidenInboxSegment.NEEDS_YOU || state.segment == AidenInboxSegment.DONE) {
        Icons.Outlined.CheckCircle
    } else {
        Icons.Outlined.Layers
    }
    AidenEmptyState(
        icon = icon,
        title = stringResource(title),
        body = stringResource(body)
    )
}

@Composable
private fun UnifiedInboxSectionHeader(kind: AidenUnifiedInboxSectionKind, count: Int) {
    val palette = AidenTheme.palette
    val titleRes = when (kind) {
        AidenUnifiedInboxSectionKind.NEEDS_YOU -> R.string.inbox_section_needs_you
        AidenUnifiedInboxSectionKind.PINNED -> R.string.inbox_section_pinned
        AidenUnifiedInboxSectionKind.UPDATES -> R.string.inbox_section_updates
        AidenUnifiedInboxSectionKind.EARLIER -> R.string.inbox_section_earlier
        AidenUnifiedInboxSectionKind.RUNNING -> R.string.unified_inbox_segment_running
        AidenUnifiedInboxSectionKind.DONE -> R.string.unified_inbox_section_done
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(start = AidenUi.ScreenGutter + 2.dp, end = AidenUi.ScreenGutter, top = 16.dp, bottom = 6.dp)
            .semantics(mergeDescendants = true) { heading() }
    ) {
        if (kind == AidenUnifiedInboxSectionKind.RUNNING) {
            AidenWorkingIndicator(size = 10.dp)
        }
        Text(
            text = stringResource(titleRes),
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary
        )
        Text(
            text = count.toString(),
            style = MaterialTheme.typography.labelMedium,
            color = palette.secondary
        )
    }
}

@Composable
private fun UnifiedInboxRowCard(
    entries: List<AidenUnifiedInboxEntry>,
    now: Instant,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.large,
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
    ) {
        Column(Modifier.fillMaxWidth()) {
            entries.forEach { entry ->
                UnifiedInboxRow(entry = entry, now = now, onOpenEntry = onOpenEntry)
            }
        }
    }
}

@Composable
private fun UnifiedInboxPromptItem(
    entry: AidenUnifiedInboxEntry,
    prompt: AidenInboxPromptCardState,
    failure: String?,
    now: Instant,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onApprovalChoice: (AidenUnifiedInboxEntry, AidenInboxApprovalChoice) -> Unit,
    onQuestionReply: (AidenUnifiedInboxEntry, AidenInboxQuestionReply) -> Unit
) {
    val chat = entry.chatSummary ?: return
    val title = entry.title.ifBlank { stringResource(R.string.workspace_new_chat) }
    val since = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
            .testTag("unified_inbox_prompt_${entry.key}")
    ) {
        if (entry.showsMachineBadge) {
            AidenMachineAttributionPill(
                machineName = entry.machineName,
                modifier = Modifier.padding(start = 4.dp, bottom = 6.dp)
            )
        }
        AidenInboxPromptCard(
            title = title,
            since = since,
            now = now,
            state = prompt,
            onOpen = { onOpenEntry(entry) },
            onApprovalChoice = { choice -> onApprovalChoice(entry, choice) },
            onQuestionReply = { reply -> onQuestionReply(entry, reply) },
            failure = failure,
            modifier = Modifier.fillMaxWidth()
        )
    }
}

@Composable
private fun UnifiedInboxRow(
    entry: AidenUnifiedInboxEntry,
    now: Instant,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val title = if (entry.isBot) {
        entry.title
    } else {
        entry.title.ifBlank { stringResource(R.string.workspace_new_chat) }
    }
    val botReason = if (entry.isBot) botReasonText(entry.botSummary) else null
    val status = unifiedRowStatus(entry = entry, now = now, botReason = botReason)
    val offlineLabel = stringResource(R.string.unified_inbox_offline)
    val unreadLabel = stringResource(R.string.inbox_status_unread)
    val openLabel = stringResource(R.string.inbox_action_open)
    val machine = entry.showsMachineBadge
    val detail = if (entry.isBot) {
        null
    } else {
        listOfNotNull(
            entry.workspaceName?.takeIf { it.isNotBlank() },
            offlineLabel.takeIf { !entry.isOnline }
        ).joinToString(" · ").takeIf { it.isNotEmpty() }
    }
    val accessibilityName = buildList {
        add(if (entry.isBot) stringResource(R.string.unified_inbox_bot_cd, title) else title)
        if (machine) add(entry.machineName)
        if (entry.isBot) botReason?.let { add(it) } else detail?.let { add(it) }
        status.label?.let { add(it) }
        status.wait?.let { add(it) }
        if (entry.unread) add(unreadLabel)
    }.joinToString(", ")
    val open = {
        haptics.selection()
        onOpenEntry(entry)
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clickable(role = Role.Button, onClick = open)
            .clearAndSetSemantics {
                contentDescription = accessibilityName
                role = Role.Button
                onClick(label = openLabel) {
                    open()
                    true
                }
            }
            .padding(horizontal = 12.dp, vertical = 8.dp)
    ) {
        Box(
            modifier = Modifier.width(28.dp),
            contentAlignment = Alignment.CenterStart
        ) {
            when {
                entry.isBot -> {
                    val initial = entry.title.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "?"
                    Box(
                        modifier = Modifier
                            .size(24.dp)
                            .background(palette.accent.copy(alpha = 0.14f), CircleShape),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            text = initial,
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.Bold,
                            color = palette.accentText
                        )
                    }
                }
                entry.rowState == AidenUnifiedInboxRowState.RUNNING && entry.isOnline -> {
                    AidenWorkingIndicator(size = 14.dp, color = palette.accent)
                }
                entry.unread -> {
                    Box(
                        Modifier
                            .size(9.dp)
                            .background(if (entry.isOnline) palette.accent else palette.secondary, CircleShape)
                    )
                }
                else -> {
                    Box(
                        Modifier
                            .size(9.dp)
                            .border(1.5.dp, palette.secondary.copy(alpha = 0.55f), CircleShape)
                    )
                }
            }
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp)
            ) {
                if (entry.chatSummary?.forkedFrom != null) {
                    Icon(
                        Icons.AutoMirrored.Filled.CallSplit,
                        contentDescription = null,
                        tint = palette.secondary,
                        modifier = Modifier.size(13.dp)
                    )
                }
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = if (entry.unread) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (entry.isOnline) palette.foreground else palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            if (machine || detail != null) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    if (machine) {
                        AidenMachineAttributionPill(machineName = entry.machineName)
                    }
                    if (detail != null) {
                        Text(
                            text = detail,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.padding(start = 8.dp)
        ) {
            if (entry.rowState == AidenUnifiedInboxRowState.RUNNING && entry.isOnline && entry.isBot) {
                AidenWorkingIndicator(size = 12.dp, color = palette.secondary)
            }
            status.label?.let { label ->
                when (status.tone) {
                    UnifiedRowTone.WARNING, UnifiedRowTone.DANGER -> {
                        val fill = if (status.tone == UnifiedRowTone.DANGER) palette.danger else palette.warning
                        val ink = if (status.tone == UnifiedRowTone.DANGER) palette.dangerText else palette.warningText
                        Text(
                            text = label,
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = ink,
                            maxLines = 1,
                            modifier = Modifier
                                .background(fill.copy(alpha = 0.12f), RoundedCornerShape(50))
                                .padding(horizontal = 7.dp, vertical = 2.dp)
                        )
                    }
                    UnifiedRowTone.WORKING, UnifiedRowTone.PLAIN -> {
                        Text(
                            text = label,
                            style = MaterialTheme.typography.labelMedium,
                            color = palette.secondary,
                            maxLines = 1
                        )
                    }
                }
            }
            status.wait?.let { wait ->
                Text(
                    text = wait,
                    style = MaterialTheme.typography.labelMedium,
                    color = palette.secondary,
                    maxLines = 1
                )
            }
        }
    }
}

@Composable
private fun AidenMachineAttributionPill(
    machineName: String,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Surface(
        shape = RoundedCornerShape(50),
        color = palette.secondary.copy(alpha = 0.14f),
        contentColor = palette.foreground,
        modifier = modifier
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp)
        ) {
            Icon(
                Icons.Outlined.Laptop,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(12.dp)
            )
            Text(
                text = machineName,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.Medium,
                color = palette.foreground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun botReasonText(bot: AidenBotSummary?): String? {
    if (bot == null) return null
    val issues = bot.issueCount ?: 0
    if (issues > 0) {
        return pluralStringResource(R.plurals.unified_inbox_bot_issues, issues, issues)
    }
    if (bot.needsYou) return stringResource(R.string.bot_activity_waiting)
    return when (bot.sessionState) {
        AidenBotSessionState.INTERRUPTED -> stringResource(R.string.chat_agent_state_interrupted)
        AidenBotSessionState.NEEDS_MODEL -> stringResource(R.string.bot_session_needs_model)
        AidenBotSessionState.RUNNING -> stringResource(R.string.bots_status_working)
        else -> null
    }
}

@Composable
private fun unifiedRowStatus(
    entry: AidenUnifiedInboxEntry,
    now: Instant,
    botReason: String?
): UnifiedRowStatus {
    if (entry.isBot) {
        val reason = botReason ?: entry.subtitle.takeIf { it.isNotBlank() }
        val tone = when (entry.rowState) {
            AidenUnifiedInboxRowState.NEEDS_INPUT, AidenUnifiedInboxRowState.NEEDS_APPROVAL -> UnifiedRowTone.WARNING
            AidenUnifiedInboxRowState.RUNNING -> UnifiedRowTone.WORKING
            else -> UnifiedRowTone.PLAIN
        }
        return UnifiedRowStatus(label = reason, wait = null, tone = tone)
    }
    val chat = entry.chatSummary ?: return UnifiedRowStatus(label = null, wait = null, tone = UnifiedRowTone.PLAIN)
    if (!entry.isOnline && entry.rowState == AidenUnifiedInboxRowState.RUNNING) {
        return UnifiedRowStatus(
            label = stringResource(R.string.unified_inbox_last_seen_running),
            wait = null,
            tone = UnifiedRowTone.PLAIN
        )
    }
    val waitingSince = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt
    return when (entry.rowState) {
        AidenUnifiedInboxRowState.NEEDS_APPROVAL -> UnifiedRowStatus(
            label = stringResource(R.string.inbox_status_approval),
            wait = AidenInboxDuration.text(waitingSince, now),
            tone = UnifiedRowTone.WARNING
        )
        AidenUnifiedInboxRowState.NEEDS_INPUT -> UnifiedRowStatus(
            label = stringResource(R.string.inbox_status_question),
            wait = AidenInboxDuration.text(waitingSince, now),
            tone = UnifiedRowTone.WARNING
        )
        AidenUnifiedInboxRowState.FAILED -> UnifiedRowStatus(
            label = stringResource(R.string.inbox_status_failed),
            wait = AidenInboxDuration.text(waitingSince, now),
            tone = UnifiedRowTone.DANGER
        )
        AidenUnifiedInboxRowState.RUNNING -> {
            val label = chat.runStartedAt?.let {
                stringResource(R.string.inbox_status_working_for, AidenInboxDuration.text(it, now))
            } ?: stringResource(R.string.inbox_status_working)
            UnifiedRowStatus(label = label, wait = null, tone = UnifiedRowTone.WORKING)
        }
        AidenUnifiedInboxRowState.READY, AidenUnifiedInboxRowState.IDLE -> {
            val doneHeld = entry.doneAt != null &&
                AidenInbox.holdsDone(AidenInbox.Signals.of(chat, isOpen = false))
            if (doneHeld) {
                return UnifiedRowStatus(
                    label = stringResource(R.string.inbox_status_done),
                    wait = null,
                    tone = UnifiedRowTone.PLAIN
                )
            }
            val snoozedUntil = entry.snoozedUntil?.takeIf { it.isAfter(now) }
            if (snoozedUntil != null) {
                val time = AidenInboxTimeText.weekdayTime(snoozedUntil, ZoneId.systemDefault(), Locale.getDefault())
                return UnifiedRowStatus(
                    label = stringResource(R.string.inbox_status_until, time),
                    wait = null,
                    tone = UnifiedRowTone.PLAIN
                )
            }
            val since = if (entry.rowState == AidenUnifiedInboxRowState.READY) {
                chat.lastAssistantAt ?: chat.updatedAt
            } else {
                chat.updatedAt
            }
            UnifiedRowStatus(
                label = null,
                wait = AidenInboxDuration.text(since, now),
                tone = UnifiedRowTone.PLAIN
            )
        }
    }
}

/**
 * Calm end of a Catch Up run: All caught up after the last row, or a note that
 * unvisited rows are still waiting when the run was left early.
 */
@Composable
fun AidenCatchUpFinishedScreen(
    ending: AidenCatchUpEnding,
    onDone: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val caughtUp = ending == AidenCatchUpEnding.ALL_CAUGHT_UP
    val title = stringResource(
        if (caughtUp) R.string.unified_inbox_catchup_finished_all_title
        else R.string.unified_inbox_catchup_finished_left_title
    )
    val body = stringResource(
        if (caughtUp) R.string.unified_inbox_catchup_finished_all_body
        else R.string.unified_inbox_catchup_finished_left_body
    )
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
            .aidenReadableWidth()
            .padding(horizontal = AidenUi.ScreenGutter)
            .testTag("unified_inbox_catchup_finished")
    ) {
        Box(
            modifier = Modifier
                .size(72.dp)
                .background(palette.raised, CircleShape),
            contentAlignment = Alignment.Center
        ) {
            Icon(
                imageVector = if (caughtUp) Icons.Outlined.CheckCircle else Icons.Outlined.Layers,
                contentDescription = null,
                tint = if (caughtUp) palette.successText else palette.secondary,
                modifier = Modifier.size(32.dp)
            )
        }
        Spacer(Modifier.height(20.dp))
        Text(
            text = title,
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.foreground,
            textAlign = TextAlign.Center
        )
        Spacer(Modifier.height(8.dp))
        Text(
            text = body,
            style = MaterialTheme.typography.bodyMedium,
            color = palette.secondary,
            textAlign = TextAlign.Center
        )
        Spacer(Modifier.height(24.dp))
        AidenPrimaryButton(
            text = stringResource(R.string.unified_inbox_catchup_finished_done),
            onClick = {
                haptics.selection()
                onDone()
            },
            modifier = Modifier.testTag("unified_inbox_catchup_finished_done")
        )
    }
}

/**
 * The Catch Up "Next" action shared by Chat and Bot Chat top bars. Attachments
 * in the composer are not carried to the next chat, so moving asks first.
 */
@Composable
fun AidenCatchUpNextToolbarButton(
    onNext: (() -> Unit)?,
    holdsAttachments: Boolean,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    remainingCount: Int? = null
) {
    if (onNext == null) return
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var confirming by remember { mutableStateOf(false) }
    val label = when {
        remainingCount == null -> stringResource(R.string.unified_inbox_next)
        remainingCount > 1 -> stringResource(R.string.inbox_catch_up_next_count, remainingCount)
        else -> stringResource(R.string.inbox_catch_up_done_button)
    }
    val description = when {
        remainingCount == null -> {
            val hint = stringResource(R.string.unified_inbox_next_hint)
            "$label, $hint"
        }
        remainingCount > 1 -> pluralStringResource(
            R.plurals.inbox_catch_up_next_count_cd,
            remainingCount,
            remainingCount
        )
        else -> label
    }
    val performNext = {
        if (enabled) {
            haptics.selection()
            if (holdsAttachments) confirming = true else onNext()
        }
    }
    Surface(
        onClick = performNext,
        enabled = enabled,
        shape = RoundedCornerShape(50),
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = palette.foreground,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .testTag("unified_inbox_next")
            .clearAndSetSemantics {
                contentDescription = description
                role = Role.Button
                onClick {
                    performNext()
                    enabled
                }
            }
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 1
            )
        }
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary,
            title = {
                Text(
                    text = stringResource(R.string.unified_inbox_discard_title),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold
                )
            },
            text = {
                Text(
                    text = stringResource(R.string.unified_inbox_discard_message),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary
                )
            },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.unified_inbox_discard_confirm),
                    destructive = true,
                    onClick = {
                        confirming = false
                        haptics.warning()
                        onNext()
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.unified_inbox_discard_stay),
                    onClick = { confirming = false }
                )
            },
            modifier = Modifier.testTag("unified_inbox_discard_dialog")
        )
    }
}

