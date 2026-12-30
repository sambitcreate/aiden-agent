package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Layers
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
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
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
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
import sbtbiswas.AidenOnTheGo.models.AidenInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenInboxSegment
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxRowState
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSection
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxSectionKind
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenWorkingIndicator
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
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
 * The three calm pills shown inside the Unified Inbox capsule selector, matching
 * iOS (`All | Needs you · N | Done`) while preserving every [AidenInboxSegment]
 * value on the store.
 */
enum class AidenInboxDisplayPill {
    ALL,
    NEEDS_YOU,
    DONE
}

/** Maps a store [AidenInboxSegment] onto its 3-pill Inbox selector choice. */
fun aidenInboxDisplayPill(segment: AidenInboxSegment): AidenInboxDisplayPill = when (segment) {
    AidenInboxSegment.NEEDS_YOU -> AidenInboxDisplayPill.NEEDS_YOU
    AidenInboxSegment.DONE -> AidenInboxDisplayPill.DONE
    AidenInboxSegment.RECENT,
    AidenInboxSegment.RUNNING -> AidenInboxDisplayPill.ALL
}

/** Maps a 3-pill Inbox selector choice back to its [AidenInboxSegment]. */
fun aidenInboxSegmentForPill(pill: AidenInboxDisplayPill): AidenInboxSegment = when (pill) {
    AidenInboxDisplayPill.ALL -> AidenInboxSegment.RECENT
    AidenInboxDisplayPill.NEEDS_YOU -> AidenInboxSegment.NEEDS_YOU
    AidenInboxDisplayPill.DONE -> AidenInboxSegment.DONE
}

/** Canonical string label resource for every [AidenInboxSegment]. */
@StringRes
fun aidenInboxSegmentLabelRes(segment: AidenInboxSegment): Int = when (segment) {
    AidenInboxSegment.NEEDS_YOU -> R.string.inbox_section_needs_you
    AidenInboxSegment.RUNNING -> R.string.unified_inbox_segment_running
    AidenInboxSegment.RECENT -> R.string.unified_inbox_segment_recent
    AidenInboxSegment.DONE -> R.string.unified_inbox_segment_done
}

/**
 * Resolves the sections shown for the active 3-pill selection. Under [AidenInboxDisplayPill.ALL]
 * every active section (Needs you, Running when [includeRunningInAll] is true, Pinned, Updates,
 * Earlier) is presented in priority order under the active machine filter, matching iOS's `All`
 * Inbox feed.
 */
fun aidenInboxDisplaySections(
    state: AidenUnifiedInboxState,
    includeRunningInAll: Boolean = true
): List<AidenUnifiedInboxSection> {
    if (aidenInboxDisplayPill(state.segment) != AidenInboxDisplayPill.ALL) {
        return state.sections
    }
    val machineId = state.selectedMachineId
    fun filterMachine(rows: List<AidenUnifiedInboxEntry>): List<AidenUnifiedInboxEntry> =
        if (machineId == null) rows else rows.filter { it.instanceId == machineId }

    val needsYou = filterMachine(state.needsYou)
    val running = filterMachine(state.running)
    val recent = filterMachine(state.recent)
    val pinned = mutableListOf<AidenUnifiedInboxEntry>()
    val updates = mutableListOf<AidenUnifiedInboxEntry>()
    val earlier = mutableListOf<AidenUnifiedInboxEntry>()
    for (entry in recent) {
        when {
            entry.pinned -> pinned += entry
            entry.placement?.section == AidenInboxSection.UPDATES ||
                (!entry.isOnline && entry.rowState == AidenUnifiedInboxRowState.RUNNING) -> updates += entry
            else -> earlier += entry
        }
    }
    return buildList {
        if (needsYou.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.NEEDS_YOU, needsYou))
        if (includeRunningInAll && running.isNotEmpty()) {
            add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.RUNNING, running))
        }
        if (pinned.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.PINNED, pinned))
        if (updates.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.UPDATES, updates))
        if (earlier.isNotEmpty()) add(AidenUnifiedInboxSection(AidenUnifiedInboxSectionKind.EARLIER, earlier))
    }
}

/**
 * The Unified Inbox across every paired computer: machine filter strip when
 * multiple computers are connected, a calm 3-pill capsule selector
 * (`All | Needs you · N | Done`), a raised Catch Up card, inline approval and
 * question cards, and clean section groups.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenInboxTabScreen(
    store: AidenUnifiedInboxStore,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    modifier: Modifier = Modifier,
    contentPadding: PaddingValues = PaddingValues(),
    @Suppress("UNUSED_PARAMETER")
    onOpenMachines: (() -> Unit)? = null,
    onAddComputer: (() -> Unit)? = null,
    onCatchUp: (() -> Unit)? = null,
    onCatchUpFinishedDone: (() -> Unit)? = null,
    onSelectMachine: (String?) -> Unit = {},
    isRefreshing: Boolean = false,
    onRefresh: (() -> Unit)? = null,
    now: Instant = Instant.now(),
    bottomContentPadding: Dp = 0.dp,
    includeRunningInAll: Boolean = true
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
                    onSelectPill = { pill ->
                        haptics.selection()
                        store.setSegment(aidenInboxSegmentForPill(pill))
                    },
                    onSelectMachine = onSelectMachine,
                    onCatchUp = startCatchUp,
                    onOpenEntry = onOpenEntry,
                    onApprovalChoice = { entry, choice -> store.answerApproval(entry, choice) },
                    onQuestionReply = { entry, reply -> store.answerQuestion(entry, reply) },
                    onAddComputer = onAddComputer,
                    now = now,
                    bottomContentPadding = bottomContentPadding,
                    includeRunningInAll = includeRunningInAll,
                    modifier = Modifier.fillMaxSize()
                )
            }
        }
    }
}

@Composable
private fun UnifiedInboxSegmentControl(
    selected: AidenInboxDisplayPill,
    needsYouCount: Int,
    onSelect: (AidenInboxDisplayPill) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val effectiveFontScale = LocalDensity.current.fontScale * AidenTheme.config.fontSize.scaleFactor
    val stacked = effectiveFontScale >= 1.3f
    Surface(
        shape = RoundedCornerShape(24.dp),
        color = palette.sidebar,
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 6.dp)
    ) {
        if (stacked) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(4.dp)
                    .selectableGroup(),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                AidenInboxDisplayPill.entries.forEach { pill ->
                    UnifiedInboxSegmentPill(
                        pill = pill,
                        isSelected = selected == pill,
                        needsYouCount = needsYouCount,
                        stacked = true,
                        reduceMotion = reduceMotion,
                        onSelect = onSelect,
                        modifier = Modifier.fillMaxWidth()
                    )
                }
            }
        } else {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(IntrinsicSize.Min)
                    .padding(4.dp)
                    .selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                AidenInboxDisplayPill.entries.forEach { pill ->
                    val pillWeight = if (pill == AidenInboxDisplayPill.NEEDS_YOU) 1.5f else 1f
                    UnifiedInboxSegmentPill(
                        pill = pill,
                        isSelected = selected == pill,
                        needsYouCount = needsYouCount,
                        stacked = false,
                        reduceMotion = reduceMotion,
                        onSelect = onSelect,
                        modifier = Modifier
                            .weight(pillWeight)
                            .fillMaxHeight()
                    )
                }
            }
        }
    }
}

@Composable
private fun UnifiedInboxSegmentPill(
    pill: AidenInboxDisplayPill,
    isSelected: Boolean,
    needsYouCount: Int,
    stacked: Boolean,
    reduceMotion: Boolean,
    onSelect: (AidenInboxDisplayPill) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val label = when (pill) {
        AidenInboxDisplayPill.ALL -> stringResource(R.string.chats_segment_all)
        AidenInboxDisplayPill.NEEDS_YOU -> if (needsYouCount > 0) {
            stringResource(R.string.unified_inbox_segment_needs_you_count, needsYouCount)
        } else {
            stringResource(R.string.inbox_section_needs_you)
        }
        AidenInboxDisplayPill.DONE -> stringResource(R.string.unified_inbox_segment_done)
    }
    val fill by animateColorAsState(
        targetValue = if (isSelected) palette.accentFill.fill else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "inbox_pill_fill"
    )
    val ink by animateColorAsState(
        targetValue = if (isSelected) palette.accentFill.content else palette.foreground,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "inbox_pill_ink"
    )
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Surface(
        shape = CircleShape,
        color = fill,
        contentColor = ink,
        border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .testTag("unified_inbox_segment_${pill.name.lowercase()}")
            .tactilePress(interaction, targetScale = 0.97f)
            .clip(CircleShape)
            .selectable(
                selected = isSelected,
                role = Role.Tab,
                interactionSource = interaction,
                indication = ripple(),
                onClick = { if (!isSelected) onSelect(pill) }
            )
            .semantics { this.selected = isSelected }
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 9.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                color = ink,
                textAlign = TextAlign.Center,
                maxLines = if (stacked) 2 else 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun UnifiedInboxCatchUpCard(
    needsYouCount: Int,
    onCatchUp: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val countText = pluralStringResource(
        R.plurals.unified_inbox_catch_up_count,
        needsYouCount,
        needsYouCount
    )
    val description = stringResource(R.string.unified_inbox_catch_up_cd, countText)
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val cardBorder = when {
        focused -> BorderStroke(2.dp, palette.focusRing)
        palette.raised == palette.canvas -> BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        else -> null
    }
    Surface(
        onClick = onCatchUp,
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        border = cardBorder,
        interactionSource = interaction,
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
            .tactilePress(interaction, targetScale = 0.985f)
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
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 56.dp)
                .padding(horizontal = 16.dp, vertical = 12.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.Layers,
                contentDescription = null,
                tint = palette.accent,
                modifier = Modifier.size(22.dp)
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Text(
                    text = stringResource(R.string.unified_inbox_catch_up),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Text(
                    text = countText,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            Icon(
                imageVector = Icons.AutoMirrored.Filled.KeyboardArrowRight,
                contentDescription = null,
                tint = palette.secondary,
                modifier = Modifier.size(20.dp)
            )
        }
    }
}

@Composable
private fun UnifiedInboxFeed(
    state: AidenUnifiedInboxState,
    onSelectPill: (AidenInboxDisplayPill) -> Unit,
    onSelectMachine: (String?) -> Unit,
    onCatchUp: () -> Unit,
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    onApprovalChoice: (AidenUnifiedInboxEntry, AidenInboxApprovalChoice) -> Unit,
    onQuestionReply: (AidenUnifiedInboxEntry, AidenInboxQuestionReply) -> Unit,
    onAddComputer: (() -> Unit)?,
    now: Instant,
    bottomContentPadding: Dp,
    includeRunningInAll: Boolean,
    modifier: Modifier = Modifier
) {
    val reduceMotion = aidenReduceMotion()
    val displayPill = aidenInboxDisplayPill(state.segment)
    val displaySections = remember(state, includeRunningInAll) {
        aidenInboxDisplaySections(state, includeRunningInAll = includeRunningInAll)
    }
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
    val offlineIds = remember(state.hosts) {
        state.hosts
            .filter { !it.isBlocked && !it.isOnline }
            .mapTo(HashSet()) { it.instanceId }
    }
    val machineFilter = state.selectedMachineId
        ?.let(AidenUnifiedMachineFilter::Machine)
        ?: AidenUnifiedMachineFilter.All

    LazyColumn(
        modifier = modifier.aidenReadableWidth(),
        contentPadding = PaddingValues(top = 4.dp, bottom = 32.dp + bottomContentPadding)
    ) {
        if (machines.size > 1) {
            item(key = "unified_inbox_machines") {
                AidenUnifiedMachineStrip(
                    labels = machines,
                    offlineIds = offlineIds,
                    filter = machineFilter,
                    onFilterChange = { next -> onSelectMachine(next.machineId) },
                    modifier = Modifier.padding(top = 2.dp, bottom = 4.dp)
                )
            }
        }
        if (state.hosts.isNotEmpty()) {
            item(key = "unified_inbox_segments") {
                UnifiedInboxSegmentControl(
                    selected = displayPill,
                    needsYouCount = state.needsYouCount,
                    onSelect = onSelectPill
                )
            }
        }
        if (displayPill != AidenInboxDisplayPill.DONE && state.showsCatchUp) {
            item(key = "unified_inbox_catch_up") {
                UnifiedInboxCatchUpCard(
                    needsYouCount = state.needsYouCount,
                    onCatchUp = onCatchUp,
                    modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                )
            }
        }
        if (displaySections.isEmpty()) {
            item(key = "unified_inbox_empty") {
                UnifiedInboxEmptyState(
                    state = state,
                    displayPill = displayPill,
                    onAddComputer = onAddComputer
                )
            }
        } else {
            displaySections.forEach { section ->
                item(key = "unified_inbox_header_${section.kind.name}") {
                    UnifiedInboxSectionHeader(
                        kind = section.kind,
                        count = section.entries.size,
                        modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
                    )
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
                                onQuestionReply = onQuestionReply,
                                modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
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
                                    onOpenEntry = onOpenEntry,
                                    modifier = if (!reduceMotion) Modifier.animateItem() else Modifier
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
    displayPill: AidenInboxDisplayPill,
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
    when {
        displayPill == AidenInboxDisplayPill.NEEDS_YOU -> {
            title = R.string.unified_inbox_empty_needs_you_title
            body = R.string.unified_inbox_empty_needs_you_body
        }
        displayPill == AidenInboxDisplayPill.DONE -> {
            title = R.string.unified_inbox_empty_done_title
            body = R.string.unified_inbox_empty_done_body
        }
        state.segment == AidenInboxSegment.RUNNING -> {
            title = R.string.unified_inbox_empty_running_title
            body = R.string.unified_inbox_empty_running_body
        }
        else -> {
            title = R.string.unified_inbox_empty_recent_title
            body = R.string.unified_inbox_empty_recent_body
        }
    }
    val icon = if (displayPill == AidenInboxDisplayPill.NEEDS_YOU || displayPill == AidenInboxDisplayPill.DONE) {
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
private fun UnifiedInboxSectionHeader(
    kind: AidenUnifiedInboxSectionKind,
    count: Int,
    modifier: Modifier = Modifier
) {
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
        modifier = modifier
            .fillMaxWidth()
            .padding(start = AidenUi.ScreenGutter + 4.dp, end = AidenUi.ScreenGutter, top = 16.dp, bottom = 6.dp)
            .semantics(mergeDescendants = true) { heading() }
    ) {
        if (kind == AidenUnifiedInboxSectionKind.RUNNING) {
            AidenWorkingIndicator(size = 10.dp)
        }
        Text(
            text = stringResource(titleRes),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.Medium,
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
    onOpenEntry: (AidenUnifiedInboxEntry) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Surface(
        color = palette.raised,
        shape = MaterialTheme.shapes.large,
        border = if (palette.raised == palette.canvas) {
            BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
        } else {
            null
        },
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 4.dp)
    ) {
        Column(Modifier.fillMaxWidth()) {
            entries.forEachIndexed { index, entry ->
                if (index > 0) {
                    HorizontalDivider(
                        color = MaterialTheme.colorScheme.outlineVariant,
                        modifier = Modifier.padding(start = 42.dp, end = 12.dp)
                    )
                }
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
    onQuestionReply: (AidenUnifiedInboxEntry, AidenInboxQuestionReply) -> Unit,
    modifier: Modifier = Modifier
) {
    val chat = entry.chatSummary ?: return
    val title = entry.title.ifBlank { stringResource(R.string.workspace_new_chat) }
    val since = chat.attentionSince ?: chat.lastAssistantAt ?: chat.updatedAt
    Column(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = AidenUi.ScreenGutter, vertical = 6.dp)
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

